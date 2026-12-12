, batch AS MATERIALIZED (
    SELECT c.id FROM classified f JOIN public.llm_calls c USING (id)
    WHERE f.reason = 'eligible' AND ($4::uuid IS NULL OR c.id = $4)
      AND c.deleted_at IS NULL
    ORDER BY f.completed_at, f.id LIMIT 100
    FOR UPDATE OF c SKIP LOCKED
)
UPDATE public.llm_calls c SET
    deleted_at = statement_timestamp(), deleted_by = $5,
    updated_at = statement_timestamp(), updated_by = $5,
    prompt = left(c.prompt,500), system_prompt = '', raw_response = '',
    response_text = '', reasoning = '', request_messages = '[]',
    usage = c.usage || '{"trace_retention":"expired"}'::jsonb,
    first_output_at = coalesce(c.first_output_at, (
        SELECT e.created_at FROM public.llm_call_events e
        WHERE e.call_id = c.id AND e.created_at >= c.started_at
          AND c.purpose IN ('agent.exec','agent.synthesis','conversation.text','conversation.audio')
          AND e.payload->>'kind'='message'
          AND ((e.payload#>>'{message,type}'='text' AND e.payload#>>'{message,content}' ~ '[^[:space:]]')
            OR (e.payload#>>'{message,type}'='tool' AND btrim(e.payload#>>'{message,tool_name}') <> ''))
        ORDER BY e.created_at LIMIT 1
    )),
    tool_calls = (
        SELECT coalesce(jsonb_agg(jsonb_strip_nulls(jsonb_build_object(
            'id', tool->>'id', 'type', tool->>'type',
            'name', CASE WHEN tool->>'name'='tool_call'
                   THEN coalesce(nullif(btrim(tool#>>'{arguments,name}'),''),'tool_call')
                   ELSE tool->>'name' END,
            'status', tool->>'status', 'started_at', tool->>'started_at', 'completed_at', tool->>'completed_at'
        )) ORDER BY ord), '[]'::jsonb)
        FROM jsonb_array_elements(CASE WHEN jsonb_typeof(c.tool_calls)='array'
                                      THEN c.tool_calls ELSE '[]' END) WITH ORDINALITY AS tools(tool,ord)
        WHERE jsonb_typeof(tool)='object'
    )
FROM batch WHERE c.id=batch.id
RETURNING c.id
