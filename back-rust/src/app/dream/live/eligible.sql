-- Work and Deep require a stable topic-less input throughout their lifecycle.
-- A conversation may still delegate Work until the turn is terminal.
AND NOT (m.metadata ? 'work_requested')
AND NOT EXISTS(SELECT FROM deep_submissions d WHERE d.message_id=m.id)
AND NOT EXISTS(SELECT FROM work w WHERE w.messenger_message_id=m.id)
AND EXISTS(SELECT FROM conversation_round_messages x
    WHERE x.message_id=m.id AND x.role='input')
AND NOT EXISTS(SELECT FROM conversation_round_messages x
    JOIN conversation_rounds turn ON turn.id=x.round_id
    WHERE x.message_id=m.id AND x.role='input'
      AND (turn.status<>'SUCCEEDED' OR turn.finished_at IS NULL
          OR turn.room_id<>m.messenger_room_id OR turn.requester_user_id IS DISTINCT FROM m.requester_user_id
          OR EXISTS(SELECT FROM conversation_work_links link WHERE link.round_id=turn.id)))
