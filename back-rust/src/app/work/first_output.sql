               coalesce(c.first_output_at,(
                   SELECT e.created_at FROM public.llm_call_events e
                   WHERE e.call_id=c.id AND e.created_at>=c.started_at
                   AND c.purpose IN ('agent.exec','agent.synthesis','conversation.text','conversation.audio')
                   AND e.payload->>'kind'='message' AND (
                       (e.payload->'message'->>'type'='text' AND
                        length(regexp_replace(e.payload->'message'->>'content','[[:space:]]','','g'))>0)
                       OR (e.payload->'message'->>'type'='tool' AND
                           length(btrim(e.payload->'message'->>'tool_name'))>0)
                   ) ORDER BY e.created_at LIMIT 1
               ))
