-- Cross-check the browser journey against the original decisions and effects.
-- Compare the tool receipt and all three browser message IDs, then check
-- the file digests inside the server without reading the prompts.
-- Embedded executor calls are linked through the Work attempt and agent run.
-- Resolve that pair to the exact attempt sealed in the terminal Work result.
CREATE TEMP VIEW verified_calls AS
SELECT c.*, coalesce(c.inference_attempt_id, embedded.id) AS verified_attempt
FROM llm_calls c
LEFT JOIN LATERAL (
    SELECT a.id FROM work w
    JOIN llm_inferences i ON i.id::text=w.execution_result#>>'{native_result,inference}'
    JOIN llm_inference_attempts a ON a.inference_id=i.id
        AND a.id::text=w.execution_result#>>'{native_result,attempt}'
    WHERE c.inference_attempt_id IS NULL AND c.purpose='agent.exec' AND w.id=c.work_id
      AND i.authority->>'manual_driver'='true' AND i.authority->>'source_kind'='work'
      AND i.authority->>'source_id'=w.id::text
      AND c.work_attempt_id::text=i.authority#>>'{origin_claim,claim,attempt_id}'
      AND c.agent_run_id::text=i.request->>'run_id'
) embedded ON true;

BEGIN ISOLATION LEVEL REPEATABLE READ READ ONLY;
DO $$
BEGIN
    IF (SELECT count(*) FROM service_action_authorizations WHERE capability_name='project_create') <> 1
       OR (SELECT count(*) FROM llm_calls WHERE tool_calls<>'[]') <> 1
       OR (SELECT count(*) FROM project_tasks WHERE title='Synthetic survey follow-up') <> 1
       OR (SELECT count(*) FROM messenger_messages WHERE text='The synthetic task was created.') <> 1
       OR (SELECT count(*) FROM messenger_messages WHERE metadata ? 'conversation_work_link_id'
           OR text='The synthetic coastal survey is complete.') <> 1 THEN
        RAISE EXCEPTION 'Expected one authorization and one created task';
    END IF;
    IF (SELECT count(*) FROM work) <> 1 OR NOT EXISTS (
        SELECT FROM work w
        JOIN verified_calls c ON c.work_id=w.id AND c.purpose='agent.exec'
        JOIN llm_inference_attempts a ON a.id=c.verified_attempt
        JOIN llm_calls decision ON decision.work_id=w.id AND decision.purpose='agent.dispatch'
        JOIN llm_inference_attempts route ON route.id=decision.inference_attempt_id
        WHERE w.status='SUCCESS' AND w.forced_route IS NULL AND w.plan IS NULL
          AND w.dispatch_result#>>'{decision_inference,inference_id}'=route.inference_id::text
          AND w.dispatch_result#>>'{decision,route}'='EXEC'
          AND w.dispatch_result#>>'{decision,effort}'='standard'
          AND w.execution_result->'native_result' @> jsonb_build_object(
              'inference',a.inference_id,'attempt',a.id,'digest',a.result->>'run_file')
    ) THEN
        RAISE EXCEPTION 'Missing dispatched Work result';
    END IF;
    -- Five physical calls belong to four distinct admissions. Only the two
    -- Chat generations on either side of the approval share an inference.
    IF (SELECT count(*) FROM llm_inferences) <> 4
       OR (SELECT count(*) FROM llm_execution_receipts) <> 4
       OR NOT EXISTS (
           SELECT FROM verified_calls c
           JOIN llm_inference_attempts a ON a.id=c.verified_attempt
           JOIN llm_execution_receipts x ON x.inference_id=a.inference_id
           WHERE x.receipt @> jsonb_build_object('type','admission','level','agent_run',
               'request_id',a.inference_id,'execution_id',a.inference_id)
           HAVING count(*)=5 AND count(DISTINCT a.inference_id)=4
              AND count(DISTINCT a.id) FILTER (WHERE c.purpose='conversation.text')=1
       ) THEN
        RAISE EXCEPTION 'Unexpected or missing execution admission';
    END IF;
    IF (SELECT array_agg(purpose::text ORDER BY started_at,id) FROM llm_calls)
        IS DISTINCT FROM ARRAY['conversation.text','conversation.text',
                               'conversation.work_objective','agent.dispatch','agent.exec']
       OR (SELECT count(*) FROM verified_calls c
           JOIN llm_inference_attempts a ON a.id=c.verified_attempt
           JOIN llm_inferences i ON i.id=a.inference_id
           WHERE c.status='completed' AND i.status='completed' AND a.status='completed'
             AND a.final_sequence IS NOT NULL AND i.request->>'run_file' ~ '^[0-9a-f]{64}$'
             AND a.result->>'run_file' ~ '^[0-9a-f]{64}$'
             AND c.input_tokens=7 AND c.output_tokens=3
             AND c.prompt='' AND c.system_prompt='' AND c.response_text=''
             AND c.request_messages='[]' AND c.reasoning='' AND c.raw_response='') <> 5 THEN
        RAISE EXCEPTION 'Unexpected generation, incomplete accounting or inline transcript';
    END IF;
END $$;

-- Only the operation identity and outcome may leave the sealed receipt.
-- Requiring the exact projection also rejects copied arguments and results.
SELECT t.id, prompt.id, m.id, notice.id FROM project_tasks t
JOIN projects p ON p.id=t.project_id AND p.label='Synthetic coastal survey'
JOIN project_task_events e ON e.task_id=t.id AND e.event_type='create'
JOIN service_action_authorizations auth ON auth.id=e.id AND auth.agent_id=e.actor_agent_id
JOIN conversation_rounds r ON auth.context_key='conversation:'||r.id||':'||
    (r.execution_result#>>'{native_result,inference}')
JOIN messenger_interactions interaction ON interaction.id=auth.interaction_id
    AND interaction.status='RESOLVED' AND interaction.room_id=r.room_id::text
JOIN messenger_messages prompt ON prompt.id::text=interaction.prompt_message_id
    AND prompt.messenger_room_id=r.room_id AND prompt.metadata->>'native_decision'=interaction.id::text
JOIN verified_calls c ON c.conversation_round_id=r.id AND c.purpose='conversation.text'
JOIN llm_inference_attempts a ON a.id=c.verified_attempt
JOIN conversation_round_messages reply ON reply.round_id=r.id AND reply.role='output'
JOIN messenger_messages m ON m.id=reply.message_id AND m.messenger_room_id=r.room_id
JOIN conversation_rounds wr ON wr.room_id=r.room_id AND wr.status='SUCCEEDED' AND wr.delivery_state='DELIVERED'
JOIN conversation_work_links l ON l.round_id=wr.id AND l.notification_state='DELIVERED'
JOIN messenger_messages notice ON notice.id=l.notification_message_id AND notice.messenger_room_id=wr.room_id
WHERE auth.capability_name='project_create' AND auth.mode='ask' AND auth.status='completed'
  AND auth.decision_source='human' AND auth.decided_at<=e.occurred_at AND length(auth.encrypted_receipt)>0
  AND auth.approver_user_id=p.owner_user_id AND m.text='The synthetic task was created.'
  AND notice.text='The synthetic coastal survey is complete.'
  AND notice.metadata @> jsonb_build_object(
      'work_id',l.work_id,'conversation_round_id',wr.id,'conversation_work_link_id',l.id)
  AND r.execution_result->'native_result' @> jsonb_build_object(
      'inference',a.inference_id,'attempt',a.id,'digest',a.result->>'run_file')
  AND r.execution_result#>>'{metadata,dispatch_result,decision,route}'='EXEC'
  AND r.execution_result#>'{metadata,dispatch_result,pipeline_policy,use_planner}'='false'
  AND c.tool_calls=jsonb_build_array(jsonb_build_object(
      'id',auth.id,'name',auth.capability_name,'type','function','status','completed'))
  AND t.title='Synthetic survey follow-up' AND r.status='SUCCEEDED' AND r.delivery_state='DELIVERED';

SELECT DISTINCT (i.request->>'run_file')||'  /data/runs/'||i.id||'/input.json'||chr(10)||
       (a.result->>'run_file')||'  /data/runs/'||i.id||'/'||a.id||'.'||(a.result->>'run_file')||'.result.json'
FROM verified_calls c
JOIN llm_inference_attempts a ON a.id=c.verified_attempt
JOIN llm_inferences i ON i.id=a.inference_id;
COMMIT;
