-- Work and all attempts are already locked FOR UPDATE. A missing result
-- is not proof of no effects. Refuse even a partially journalled call.
WITH attempts AS (
    SELECT id FROM public.work_attempts WHERE work_id=$1
)
SELECT NOT EXISTS(SELECT FROM public.llm_calls c
            WHERE c.work_id=$1 OR c.work_attempt_id IN (SELECT id FROM attempts))
    AND NOT EXISTS(SELECT FROM public.llm_inferences i
            WHERE i.request->>'work_id'=$1::text OR i.authority->>'source_id'=$1::text
               OR i.authority#>>'{origin_claim,work_id}'=$1::text
               OR i.request->>'work_attempt_id' IN (SELECT id::text FROM attempts)
               OR i.authority#>>'{origin_claim,attempt_id}' IN (SELECT id::text FROM attempts))
    AND NOT EXISTS(SELECT FROM public.work_amendments WHERE work_id=$1)
    AND NOT EXISTS(SELECT FROM public.work WHERE parent_id=$1 OR source_work_id=$1)
    AND NOT EXISTS(SELECT FROM public.conversation_work_links WHERE work_id=$1)
    AND NOT EXISTS(SELECT FROM public.work_file_link_repairs WHERE work_id=$1)
    AND NOT EXISTS(SELECT FROM public.service_work_mcp_receipts WHERE work_id=$1)
    AND NOT EXISTS(SELECT FROM public.process_runs WHERE work_id=$1 OR await_work_id=$1)
    AND NOT EXISTS(SELECT FROM public.service_action_authorizations WHERE context_key='work:'||$1::text)
    AND NOT EXISTS(SELECT FROM public.runtime_run_grants WHERE context_key='work:'||$1::text)
    AND NOT EXISTS(SELECT FROM public.messenger_interactions WHERE metadata->>'work_id'=$1::text)
    AND NOT EXISTS(SELECT FROM public.messenger_messages WHERE metadata->>'work_id'=$1::text)
