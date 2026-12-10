-- Close authority issued to removed runtimes. Historical runs and approvals remain readable.
UPDATE public.service_action_authorizations AS approval
SET status = 'invalidated', encrypted_arguments = NULL, notification_due_at = NULL,
    wake_due_at = now(), finished_at = now()
FROM public.runtime_run_grants AS run_grant
WHERE approval.runtime_grant_id = run_grant.id
  AND run_grant.runtime IN ('codex', 'deepseek_harness', 'hermes', 'claude_agent')
  AND approval.status IN ('pending', 'approved');

UPDATE public.runtime_run_grants
SET active = false
WHERE active AND runtime IN ('codex', 'deepseek_harness', 'hermes', 'claude_agent');

-- Preserve a completed selection of an embedded driver, including one still
-- carrying a cleanup receipt. Do not reinterpret a retired remote checkpoint.
UPDATE public.agents AS agent
SET agent_driver = CASE
      WHEN agent.agent_driver IN ('internal', 'claude_embedded') THEN agent.agent_driver
      ELSE 'internal'
    END,
    work_harness_id = NULL
WHERE agent.agent_driver IN ('codex', 'deepseek_harness', 'hermes', 'claude_agent')
   OR EXISTS (
       SELECT FROM public.agent_harnesses AS assignment
       WHERE assignment.agent_id = agent.id
         AND (assignment.provider_code <> 'openai_messages'
           OR assignment.provider_metadata->'target_internal' = 'true'::jsonb)
   );

DELETE FROM public.agent_harnesses
WHERE provider_code <> 'openai_messages'
   OR provider_metadata->'target_internal' = 'true'::jsonb;

-- External endpoints never needed provisioning. A selection made before a
-- managed runtime finished cleanup is usable as the selected external endpoint.
UPDATE public.agent_harnesses
SET lifecycle_status = 'ready', last_error = NULL,
    provider_metadata = provider_metadata - 'previous_provider_code' - 'selection_operation'
WHERE provider_code = 'openai_messages'
  AND provider_metadata->>'previous_provider_code' IN ('codex', 'deepseek_harness', 'hermes', 'claude_agent');
