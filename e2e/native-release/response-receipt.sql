BEGIN READ ONLY;
WITH room AS (
  SELECT id FROM public.messenger_rooms WHERE label = 'First native release conversation' AND kind = 'direct'
), inbound AS (
  SELECT message.remote_message_id FROM public.messenger_messages AS message JOIN room ON room.id = message.messenger_room_id
  WHERE message.direction = 'inbound' AND message.text = 'Which leaf did our fictional greenhouse record?'
), outbound AS (
  SELECT 1 FROM public.messenger_messages AS message JOIN room ON room.id = message.messenger_room_id
  JOIN inbound ON inbound.remote_message_id = message.reply_to
  WHERE message.direction = 'outbound' AND message.text = 'The fictional greenhouse recorded one silver leaf.'
), successful AS (
  SELECT round.id FROM public.conversation_rounds AS round JOIN room ON room.id = round.room_id
  WHERE round.status = 'SUCCEEDED' AND round.finished_at IS NOT NULL AND round.lease_token IS NULL
    AND round.attempt_count = 1 AND NOT round.response_only
), receipt AS (
  SELECT 1 FROM public.llm_calls AS call JOIN successful ON successful.id = call.conversation_round_id
  JOIN public.agents AS agent ON agent.id = call.agent_id
  JOIN public.users AS owner ON owner.id = call.requester_user_id AND agent.user_id = owner.id
  WHERE agent.code = 'first-native-text-agent' AND owner.email = 'first-install@example.com'
    AND call.id = successful.id AND call.status = 'completed' AND call.completed_at IS NOT NULL
    AND call.purpose = 'conversation.text' AND call.provider_code = 'openrouter' AND call.reasoning_effort = 'low'
    AND call.effective_model = 'deepseek/deepseek-v4.1-flash-1017' AND call.upstream_request_id = 'resp-first-native-release-chat'
    AND call.response_text = 'The fictional greenhouse recorded one silver leaf.'
    AND call.input_tokens = 12 AND call.output_tokens = 3 AND call.total_tokens = 15
    AND call.cache_read_tokens = 2 AND call.cache_write_tokens = 1 AND call.reasoning_tokens = 1
    AND abs(call.inference_cost - 0.000023) < 0.000000001 AND NOT call.cost_estimated
    AND NOT EXISTS (SELECT FROM public.llm_provider_permits AS permit WHERE permit.call_id = call.id)
)
SELECT (SELECT count(*) FROM inbound), (SELECT count(*) FROM outbound), (SELECT count(*) FROM successful),
       (SELECT count(*) FROM receipt), (SELECT count(*) FROM public.llm_calls);
COMMIT;
