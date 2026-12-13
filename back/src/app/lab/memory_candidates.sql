-- Select the newest sources of each kind by creation time before merging by completion time.
WITH managed AS (
    SELECT id FROM agents WHERE user_id=$1 AND deleted_at IS NULL
), tasks AS (
    SELECT w.id AS source_id, 'work' AS source_kind, NULL::uuid AS call_id, w.id AS work_id,
           w.label, 'Work' AS model, w.created_at, coalesce(w.objective,'') AS input_preview
      FROM work w
     WHERE w.deleted_at IS NULL AND w.status='SUCCESS' AND w.data->>'objective_blocker' IS NULL
       AND w.topic_id IS NOT NULL AND w.agent_id IS NOT NULL
       AND ($1::int IS NULL OR w.agent_id IN (SELECT id FROM managed))
       AND ($2='%%' OR w.label ILIKE $2 OR w.objective ILIKE $2)
     ORDER BY w.created_at DESC LIMIT $3
), rounds AS (
    SELECT r.id AS source_id, 'conversation_round' AS source_kind, NULL::uuid AS call_id, NULL::uuid AS work_id,
           CASE WHEN room.label IS NOT NULL THEN 'Messenger · '||room.label
                ELSE 'Voice · '||left(coalesce(r.effective_objective,''),120) END AS label,
           CASE WHEN r.voice_session_id IS NOT NULL THEN 'Voice' ELSE 'Conversation' END AS model,
           coalesce(r.finished_at,r.created_at) AS created_at,
           coalesce(nullif(r.effective_objective,''), (
               SELECT m.text FROM conversation_round_messages rm
               JOIN messenger_messages m ON m.id=rm.message_id AND m.deleted_at IS NULL
               WHERE rm.round_id=r.id AND rm.role='input' ORDER BY rm.sequence LIMIT 1
           ), '') AS input_preview
      FROM conversation_rounds r
      JOIN messenger_rooms room ON room.id=r.room_id AND room.deleted_at IS NULL
      JOIN connections c ON c.id=room.connection_id
     WHERE r.status IN ('SUCCEEDED','ERROR_RESOLVED','COMPLETED')
       AND r.topic_id IS NOT NULL AND r.contact_memory_item_id IS NOT NULL
       AND ($1::int IS NULL OR c.agent_id IN (SELECT id FROM managed))
       AND ($2='%%' OR r.effective_objective ILIKE $2 OR EXISTS (
           SELECT FROM conversation_round_messages rm
           JOIN messenger_messages m ON m.id=rm.message_id AND m.deleted_at IS NULL
           WHERE rm.round_id=r.id AND m.text ILIKE $2
       ))
     ORDER BY r.created_at DESC LIMIT $3
)
SELECT * FROM tasks UNION ALL SELECT * FROM rounds
ORDER BY created_at DESC, source_kind DESC LIMIT $3
