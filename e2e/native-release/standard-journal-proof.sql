BEGIN READ ONLY;
WITH room AS (
  SELECT room.id, room.topic_id, connection.agent_id FROM public.messenger_rooms AS room
  JOIN public.connections AS connection ON connection.id = room.connection_id
  WHERE room.label = 'First native release conversation' AND room.kind = 'direct'
), messages AS (
  SELECT message.* FROM public.messenger_messages AS message JOIN room ON room.id = message.messenger_room_id
), first_message AS (
  SELECT * FROM messages WHERE direction = 'inbound' AND text = 'Which leaf did our fictional greenhouse record?'
),
rounds AS (SELECT round.* FROM public.conversation_rounds AS round JOIN room ON room.id = round.room_id),
calls AS (SELECT call.* FROM public.llm_calls AS call JOIN rounds ON rounds.id = call.conversation_round_id),
proposal AS (
  SELECT receipt.* FROM public.dream_receipts AS receipt JOIN first_message ON first_message.id::text = receipt.subject_id
  WHERE receipt.mechanism_key = 'topic.classify_message' AND receipt.subject_kind = 'message'
    AND receipt.status = 'success' AND receipt.result_count = 1 AND receipt.lease_token IS NULL
    AND receipt.prepared_payload->>'creation_mode' = 'propose'
    AND receipt.prepared_payload->>'classification_trigger' = 'message_admission'
    AND receipt.prepared_payload->'candidate_ids' = '[]'::jsonb
    AND receipt.prepared_payload->'decision' @> '{"action":"create","title":"Fictional greenhouse botany","keywords":["greenhouse","botany"]}'::jsonb
), topic_calls AS (
  SELECT call.id, call.upstream_request_id FROM public.llm_calls AS call
  JOIN proposal ON call.correlation_ref = 'dream-receipt:' || proposal.id::text
  WHERE call.purpose = 'dream.topic_creation' AND call.provider_code = 'openrouter'
    AND call.effective_model = 'deepseek/deepseek-v4.1-flash-1017' AND call.reasoning_effort = 'none'
    AND call.upstream_request_id = 'synthetic-standard-topic-proposal'
    AND call.task_id IS NULL AND call.status = 'completed' AND call.input_tokens = 41 AND call.output_tokens = 8 AND call.total_tokens = 49
    AND abs(call.inference_cost - 0.000019) < 0.000000001 AND abs(proposal.cost - call.cost) < 0.000000001
), topic_choices AS (
  SELECT choice.* FROM public.messenger_interactions AS choice JOIN room ON room.id::text = choice.room_id
  JOIN first_message ON choice.user_id = first_message.user_id
  JOIN proposal ON choice.metadata->>'idempotency_key' = 'topic-approval:' || proposal.id::text
  JOIN messages AS prompt ON prompt.id::text = choice.prompt_message_id AND prompt.direction = 'outbound'
  WHERE choice.kind = 'topic_creation_approval' AND choice.agent_id = room.agent_id
    AND choice.connection_id = first_message.connection_id AND choice.service_id = first_message.service_id
    AND choice.metadata->'topic_payload' = proposal.prepared_payload
)
SELECT json_build_object(
  'messages', (SELECT count(*) FROM messages),
  'transcript_messages', (SELECT count(*) FROM messages WHERE
    (direction = 'inbound' AND text IN ('Which leaf did our fictional greenhouse record?', 'Please read the official product documentation catalogue and confirm it is available.'))
    OR (direction = 'outbound' AND text IN ('The fictional greenhouse recorded one silver leaf.', 'The installation has an indexed product documentation catalogue.'))),
  'rounds', (SELECT count(*) FROM rounds),
  'successful_rounds', (SELECT count(*) FROM rounds WHERE status = 'SUCCEEDED' AND finished_at IS NOT NULL AND lease_token IS NULL),
  'expended_rounds', (SELECT count(*) FROM rounds WHERE attempt_count = 1 AND NOT response_only),
  'journaled_calls', (SELECT count(*) FROM public.llm_calls),
  'decision_calls', (SELECT count(*) FROM public.llm_calls WHERE effective_model = 'typesafe/jev-1.13'),
  'voice_calls', (SELECT count(*) FROM public.llm_calls WHERE purpose = 'conversation.audio'),
  'text_turns', (SELECT count(DISTINCT upstream_request_id) FROM calls
    WHERE purpose = 'conversation.text' AND provider_code = 'openrouter' AND effective_model = 'deepseek/deepseek-v4.1-flash-1017'
      AND reasoning_effort = 'low' AND status = 'completed'
      AND upstream_request_id IN ('standard-first-reply', 'standard-documentation-read', 'standard-documentation-reply')
      AND input_tokens = 14 AND output_tokens = 6 AND total_tokens = 20 AND abs(inference_cost - 0.000024) < 0.000000001),
  'topic_calls', (SELECT count(*) FROM topic_calls),
  'topic_receipts', (SELECT count(*) FROM proposal),
  'topic_choices', (SELECT count(*) FROM topic_choices),
  'topic_rejections', (SELECT count(*) FROM topic_choices WHERE status = 'RESOLVED' AND resolution->>'option_id' = 'reject'),
  'topics_created', (SELECT count(*) FROM public.topics WHERE deleted_at IS NULL),
  'topic_assignments', (SELECT count(*) FROM messages WHERE topic_id IS NOT NULL)
    + (SELECT count(*) FROM rounds WHERE topic_id IS NOT NULL) + (SELECT count(*) FROM room WHERE topic_id IS NOT NULL),
  'permits', (SELECT count(*) FROM public.llm_provider_permits)
);
COMMIT;
