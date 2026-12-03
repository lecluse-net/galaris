WITH target AS (
    SELECT id, requester_user_id, status, delivery_state, effect_started
    FROM conversation_rounds WHERE room_id = '4c5c4065-adc0-4b9e-88eb-f05b4f7d0320'
), owned AS (
    SELECT t.id, l.round_id
    FROM tasks t JOIN conversation_task_links l ON l.task_id = t.id
    JOIN target r ON r.id = l.round_id AND t.requester_user_id = r.requester_user_id
    WHERE t.label = 'Inventory the synthetic lighthouse.'
      AND t.objective = '<p>Inventory the synthetic lighthouse.</p>'
)
SELECT (SELECT count(*) FROM target WHERE status='SUCCEEDED' AND delivery_state='DELIVERED' AND effect_started),
       (SELECT count(*) FROM tasks t JOIN agents a ON a.id=t.agent_id WHERE a.code='native-chat-browser-observer'),
       (SELECT count(*) FROM owned),
       (SELECT count(*) FROM service_action_authorizations a JOIN target r ON a.context_key='round:'||r.id::text
        WHERE a.capability_name='task_run' AND a.status='completed' AND a.decision_source='human'
          AND a.encrypted_receipt IS NOT NULL),
       (SELECT count(*) FROM conversation_round_messages l JOIN target r ON r.id=l.round_id WHERE l.role='input'),
       (SELECT count(*) FROM conversation_round_messages l JOIN owned t ON t.round_id=l.round_id
        JOIN messenger_messages m ON m.id=l.message_id
        WHERE l.role='output' AND m.direction='outbound' AND m.deleted_at IS NULL
          AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
          AND m.text LIKE '%galaris://task/'||t.id::text),
       (SELECT count(*) FROM llm_calls c JOIN target r ON c.conversation_round_id=r.id);
