-- Only for the disposable native Chat browser database. The real signup
-- route has already created the administrator and the browser account.
BEGIN;

SELECT id AS human_id FROM users WHERE email = 'native-chat-browser@example.com' AND is_active \gset
SELECT id AS manager_id FROM users WHERE email = 'native-chat-owner@example.com' AND is_active \gset
SELECT id AS service_id FROM services WHERE code = 'chat' \gset
SELECT id AS read_privilege_id FROM privileges WHERE code = 'CHAT_ACCESS' \gset

INSERT INTO roles (code) VALUES ('native-chat-browser-fixture') RETURNING id AS role_id \gset
INSERT INTO role_privileges (role_id, privilege_id) VALUES (:'role_id', :'read_privilege_id');
UPDATE assignments SET is_default = false WHERE user_id = :'human_id';
INSERT INTO assignments (user_id, role_id, is_default) VALUES (:'human_id', :'role_id', true);

INSERT INTO titles (label, gender) VALUES ('Browser fixture title', 'X') RETURNING id AS title_id \gset
INSERT INTO agents (user_id, title_id, first_name, last_name, code)
VALUES (:'manager_id', :'title_id', 'Synthetic', 'Observer', 'native-chat-browser-observer')
RETURNING id AS agent_id \gset

\if :writable
SELECT id AS send_privilege_id FROM privileges WHERE code = 'CHAT_SEND' \gset
INSERT INTO role_privileges (role_id, privilege_id) VALUES (:'role_id', :'send_privilege_id');
INSERT INTO agent_groups (name) VALUES ('Native browser fixture group') RETURNING id AS team_id \gset
INSERT INTO team_users (team_id, user_id) VALUES (:'team_id', :'human_id');
INSERT INTO agent_teams (agent_id, team_id) VALUES (:'agent_id', :'team_id');
\endif

INSERT INTO connections (service_id, agent_id, active)
VALUES (:'service_id', :'agent_id', true) RETURNING id AS connection_id \gset

INSERT INTO messenger_users (id, service_id, external_id, display_name, galaris_user_id)
VALUES (gen_random_uuid(), :'service_id', 'user:' || :'human_id', 'Browser reader', :'human_id')
ON CONFLICT (service_id, external_id) DO UPDATE SET galaris_user_id = EXCLUDED.galaris_user_id
RETURNING id AS human_messenger_id \gset

INSERT INTO messenger_users (id, service_id, external_id, display_name, is_ai, agent_id)
VALUES (gen_random_uuid(), :'service_id', 'agent:' || :'agent_id', 'Synthetic Observer', true, :'agent_id')
RETURNING id AS agent_messenger_id \gset

INSERT INTO messenger_rooms (id, connection_id, external_id, label, kind, conversation_type, updated_at)
VALUES (:'room_id', :'connection_id', 'native-browser-fixture', 'Synthetic observatory', 'direct', 'text', now());

INSERT INTO messenger_room_users (room_id, user_id, role)
VALUES (:'room_id', :'human_messenger_id', 'owner'), (:'room_id', :'agent_messenger_id', 'member');

INSERT INTO messenger_messages
    (id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id, room_id,
     messenger_user_id, sender_messenger_user_id, user_id, text, status, created_at, counts_as_unread)
VALUES
    (gen_random_uuid(), :'connection_id', :'service_id', 'internal', 'fixture-question', 'inbound',
     :'room_id', 'native-browser-fixture', :'human_messenger_id', :'human_messenger_id', 'user:' || :'human_id',
     'Can you check the synthetic sensor?', 'accepted', now() - interval '3 seconds', false)
RETURNING id AS question_id \gset

INSERT INTO messenger_messages
    (id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id, room_id,
     messenger_user_id, sender_messenger_user_id, user_id, reply_to, text, status, created_at, counts_as_unread, metadata)
VALUES
    (gen_random_uuid(), :'connection_id', :'service_id', 'internal', 'fixture-answer', 'outbound',
     :'room_id', 'native-browser-fixture', :'agent_messenger_id', :'agent_messenger_id', 'agent:' || :'agent_id',
     'fixture-question', 'The synthetic sensor reported clear skies.', 'delivered', now() - interval '1 second',
     false, jsonb_build_object('sender_id', 'agent:' || :'agent_id'))
RETURNING id AS answer_id \gset

INSERT INTO conversation_rounds
    (id, room_id, requester_user_id, language, status, delivery_state, attempt_count, effect_started,
     created_at, finished_at, execution_result)
VALUES
    (:'round_id', :'room_id', :'human_id', 'en', 'SUCCEEDED', 'DELIVERED', 1, true,
     now() - interval '2 seconds', now(),
     '{"tools_used":["read_fixture_sensor"],"execution_time":1.5,"cost":0}');

INSERT INTO conversation_round_messages (round_id, message_id, role, sequence, response_sequence)
VALUES (:'round_id', :'question_id', 'input', 1, NULL), (:'round_id', :'answer_id', 'output', 1, 1);
COMMIT;
