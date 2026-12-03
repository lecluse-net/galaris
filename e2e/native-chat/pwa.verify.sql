-- The browser has changed shell twice, but no request or reply was replayed.
WITH rounds AS (
    SELECT id, status, delivery_state FROM conversation_rounds
    WHERE room_id = '4c5c4065-adc0-4b9e-88eb-f05b4f7d0320'
), messages AS (
    SELECT l.role, m.direction, m.text, m.metadata
    FROM rounds r JOIN conversation_round_messages l ON l.round_id = r.id
    JOIN messenger_messages m ON m.id = l.message_id
    WHERE m.deleted_at IS NULL
), calls AS (
    SELECT c.status, c.upstream_request_id
    FROM rounds r JOIN llm_calls c ON c.conversation_round_id = r.id
)
SELECT (SELECT count(*) FROM rounds),
       (SELECT count(*) FROM rounds WHERE status = 'SUCCEEDED' AND delivery_state = 'DELIVERED'),
       (SELECT count(*) FROM messages),
       (SELECT count(*) FROM messages WHERE role = 'input' AND direction = 'inbound'
        AND text = 'Will the synthetic Chat message survive a PWA update?'),
       (SELECT count(*) FROM messages WHERE role = 'output' AND direction = 'outbound'
        AND text = 'The synthetic station recorded one blue petal.'
        AND metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb),
       (SELECT count(*) FROM calls),
       (SELECT count(*) FROM calls WHERE status = 'completed' AND NULLIF(upstream_request_id, '') IS NOT NULL);
