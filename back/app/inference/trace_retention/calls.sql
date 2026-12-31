WITH calls AS (
    INSERT INTO llm_calls(id,agent_run_id,process_run_id,work_id,conversation_round_id,inference_attempt_id,
        provider_name,requested_model,effective_model,status,stream,request_messages,prompt,system_prompt,
        response_text,reasoning,tool_calls,usage,input_tokens,output_tokens,total_tokens,cache_read_tokens,
        cache_write_tokens,reasoning_tokens,created_at,started_at,completed_at,duration,updated_at,deleted_at,purpose,cost,raw_response)
    SELECT gen_random_uuid(),$1,CASE WHEN n=1 THEN $1::uuid END,CASE WHEN n=2 THEN $3::uuid END,
        CASE WHEN n=3 THEN $4::uuid END,CASE WHEN n=4 THEN $5::uuid END,
        'Synthetic','test','test',CASE WHEN n=5 THEN 'running' ELSE 'completed' END,true,
        '[{}]',repeat('é',600),'System','Answer','Reasoning',
        '[{"id":"a","name":"tool_call","arguments":{"name":"read","value":"synthetic"},"status":"completed","result":"private"}]',
        '{"marker":"keep"}',2,3,5,0,0,0,old,old,CASE WHEN n=6 THEN $2 ELSE old END,0,
        CASE WHEN n=7 THEN $2 ELSE old END,CASE WHEN n=8 THEN old END,'agent.exec',0.75,'Raw'
    FROM generate_series(1,8) n CROSS JOIN (SELECT $2::timestamptz-interval '1 day' AS old) t
    RETURNING id,started_at
)
INSERT INTO llm_call_events(id,call_id,sequence,created_at,payload)
SELECT gen_random_uuid(),id,1,started_at,'{"kind":"message","message":{"type":"text","content":"Synthetic"}}'
FROM calls
