-- A published and closed historical Deep session. Its private checkpoint
-- never belongs in the browser response. No model or worker is seeded.
BEGIN;

SELECT agent.id AS agent_id, human.id AS human_id
FROM agents agent CROSS JOIN users human
WHERE agent.code = 'native-chat-browser-observer' AND human.email = 'native-chat-browser@example.com' \gset

INSERT INTO messenger_messages
    (id, connection_id, service_id, platform, remote_message_id, direction, messenger_room_id, room_id,
     messenger_user_id, sender_messenger_user_id, user_id, requester_user_id, text, status, counts_as_unread)
SELECT gen_random_uuid(), c.id, c.service_id, 'internal', 'fixture-closed-deep-input', 'inbound', r.id,
       r.external_id, u.id, u.id, u.external_id, :'human_id', 'Read the synthetic archived sensor.', 'accepted', false
FROM messenger_rooms r JOIN connections c ON c.id = r.connection_id
JOIN messenger_users u ON u.service_id = c.service_id AND u.galaris_user_id = :'human_id'
WHERE r.id = :'room_id' RETURNING id AS message_id \gset

INSERT INTO deep_sessions (id,room_id,agent_id,requester_user_id,driver_code,target,native_history,closed_at)
VALUES (gen_random_uuid(), :'room_id', :'agent_id', :'human_id', 'hermes', '{}', 'synthetic-private-checkpoint', now())
RETURNING id AS session_id \gset

INSERT INTO deep_submissions (id,session_id,message_id,state,last_sequence,encrypted_checkpoint)
VALUES ('4c5c4065-adc0-4b9e-88eb-f05b4f7d0331', :'session_id', :'message_id', 'failed', 2, 'synthetic-private-checkpoint');

INSERT INTO deep_events (id,submission_id,sequence,kind,payload) VALUES
    (gen_random_uuid(), '4c5c4065-adc0-4b9e-88eb-f05b4f7d0331', 1, 'activity',
        '{"activity_ref":"archived-sensor","tool_name":"read_archived_sensor","activity_state":"completed","content":"One synthetic archived measurement.","success":true}'),
    (gen_random_uuid(), '4c5c4065-adc0-4b9e-88eb-f05b4f7d0331', 2, 'failure', '{"code":"http","http_status":502}');

COMMIT;
