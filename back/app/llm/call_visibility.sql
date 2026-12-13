-- Authenticated supervision scope, shared by REST and Socket.IO.
-- A NULL owner is granted only by the caller's live AGENT_MANAGE_ALL check.
WITH owned_agents AS MATERIALIZED (
    SELECT id FROM public.agents
    WHERE user_id = $1 AND deleted_at IS NULL
), scoped_calls AS NOT MATERIALIZED (
    SELECT c.id, c.started_at, c.status, c.deep_session_id, c.deleted_at, c.cost, c.inference_cost,
           c.work_id, c.work_attempt_id, c.agent_run_id, c.conversation_round_id,
           c.process_run_id, c.correlation_ref, c.purpose
    FROM public.llm_calls c
    WHERE ($1::integer IS NULL OR c.agent_id IN (SELECT id FROM owned_agents)
          OR EXISTS (
              SELECT FROM public.work w
              WHERE w.id = c.work_id AND w.deleted_at IS NULL
                AND w.agent_id IN (SELECT id FROM owned_agents)
          )
          OR EXISTS (
              SELECT FROM public.conversation_rounds r
              JOIN public.messenger_rooms m ON m.id = r.room_id AND m.deleted_at IS NULL
              JOIN public.connections n ON n.id = m.connection_id
              WHERE r.id = c.conversation_round_id AND n.agent_id IN (SELECT id FROM owned_agents)
          )
          OR EXISTS (
              SELECT FROM public.process_runs p
              WHERE p.id = c.process_run_id AND p.deleted_at IS NULL
                AND p.launcher_agent_id IN (SELECT id FROM owned_agents)
          )
      )
      AND NOT EXISTS (
          SELECT FROM public.llm_inference_attempts attempt
          JOIN public.llm_inferences inference ON inference.id = attempt.inference_id
          WHERE attempt.id = c.inference_attempt_id AND
                (inference.request -> ($2::text) = 'true'::jsonb
                 OR inference.authority->>'source_kind' = 'goal_tracking')
      )
), supervisable_calls AS NOT MATERIALIZED (
    SELECT * FROM scoped_calls WHERE deleted_at IS NULL
)
