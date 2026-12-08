DO $verify_voice$
DECLARE
    target integer := (SELECT id FROM public.services WHERE code IN ('conversation', 'chat') ORDER BY code = 'conversation' DESC LIMIT 1);
    active_connection integer;
    inactive_connection integer;
    archived_connection integer;
    new_connection integer;
    conversation_round text := CASE WHEN EXISTS (SELECT FROM public.services WHERE code='conversation')
        THEN 'conversation_round_get' ELSE 'chat_round_get' END;
BEGIN
    SELECT c.id INTO STRICT active_connection FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
        WHERE c.service_id = target AND a.code = 'synthetic-voice-active' AND c.active;
    SELECT c.id INTO STRICT inactive_connection FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
        WHERE c.service_id = target AND a.code = 'synthetic-voice-off' AND c.active;
    SELECT c.id INTO STRICT archived_connection FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
        WHERE c.service_id = target AND a.code = 'synthetic-voice-archived' AND NOT c.active;
    SELECT c.id INTO STRICT new_connection FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
        WHERE c.service_id = target AND a.code = 'synthetic-voice-newtarget' AND c.active;
    IF EXISTS (SELECT FROM public.services WHERE code = 'voice') OR EXISTS (
            SELECT FROM public.connections WHERE service_id = (SELECT origin FROM voice_fixture_before)
       ) OR EXISTS (SELECT FROM public.connections c JOIN public.agents a ON a.id = c.agent_id
                    WHERE c.service_id = target AND a.code = 'synthetic-voice-orphan') THEN
        RAISE EXCEPTION 'Voice migration retained the source or provisioned an unrelated agent';
    END IF;
    IF (SELECT array_agg(connection_id ORDER BY connection_id) FROM public.connection_params
           WHERE param_name = 'voice.auto_answer' AND param_value = 'true'
             AND connection_id IN (active_connection, inactive_connection, archived_connection, new_connection))
            IS DISTINCT FROM ARRAY(SELECT id FROM unnest(ARRAY[active_connection, archived_connection, new_connection]) AS ids(id) ORDER BY id) THEN
        RAISE EXCEPTION 'Voice auto-answer changed independently of the source account activation';
    END IF;
    IF NOT EXISTS (SELECT FROM public.service_function_state f, voice_fixture_before b WHERE f.id = b.global_rule
                   AND f.service_id = target AND f.function_name = 'voice_call_list' AND f.state = 'disabled')
       OR NOT EXISTS (SELECT FROM public.connection_function_state f, voice_fixture_before b WHERE f.id = b.local_rule
                      AND f.connection_id = active_connection AND f.function_name = 'voice_call_stop' AND f.state = 'ask')
       OR NOT EXISTS (SELECT FROM public.connection_function_state WHERE connection_id = active_connection
                      AND function_name = 'voice_call_start' AND state = 'ask')
       OR (SELECT count(*) FROM public.connection_function_state WHERE connection_id = inactive_connection
              AND function_name IN ('voice_call_start','voice_call_stop') AND state = 'disabled') <> 2
       OR (SELECT count(*) FROM public.connection_function_state WHERE connection_id IN (archived_connection, new_connection)
                       AND function_name = conversation_round AND state = 'disabled') <> 2 THEN
        RAISE EXCEPTION 'Voice consent, revocation, or unrelated Conversation exposure changed';
    END IF;
    IF NOT EXISTS (SELECT FROM public.service_action_authorizations a, voice_fixture_before b
                   WHERE a.operation_key = 'synthetic-voice-history' AND a.service_id = target
                     AND a.connection_id = active_connection AND to_jsonb(a) - 'service_id' - 'connection_id' = b.ledger) THEN
        RAISE EXCEPTION 'Voice authorization rebinding changed the historical ledger';
    END IF;
    IF conversation_round = 'chat_round_get' AND NOT EXISTS (SELECT FROM public.connection_params
                WHERE connection_id = new_connection AND param_name = 'chat.channel_enabled' AND param_value = 'false') THEN
        RAISE EXCEPTION 'A historical Voice account unexpectedly opted into native Chat';
    END IF;
END
$verify_voice$;
