-- The Voice caller has already checked the authenticated owner's agent scope.
-- Recheck the exact durable turn/session and reject contradictory lineage.
WITH visible AS NOT MATERIALIZED (
    SELECT c.id, c.conversation_round_id
    FROM public.llm_calls c
    JOIN public.conversation_rounds t
      ON t.id = c.conversation_round_id
    JOIN public.voice_sessions s ON s.id = t.voice_session_id
    JOIN public.messenger_rooms r ON r.id = s.messenger_room_id
    JOIN public.connections n ON n.id = r.connection_id
    WHERE c.conversation_round_id = ANY($1::uuid[]) AND c.deleted_at IS NULL
      AND ($3::uuid IS NULL OR t.voice_session_id = $3)
      AND ($4::integer IS NULL OR n.agent_id = $4)
      AND (c.agent_id IS NULL OR c.agent_id = n.agent_id)
      AND (c.work_id IS NULL OR EXISTS (
          SELECT FROM public.work w WHERE w.id = c.work_id AND w.agent_id = n.agent_id
      ))
      AND (c.process_run_id IS NULL OR EXISTS (
          SELECT FROM public.process_runs p
          WHERE p.id = c.process_run_id AND p.launcher_agent_id = n.agent_id
      ))
      AND (c.deep_session_id IS NULL OR EXISTS (
          SELECT FROM public.deep_sessions d
          WHERE d.id = c.deep_session_id AND d.agent_id = n.agent_id AND d.room_id = s.messenger_room_id
      ))
      AND (c.deep_submission_id IS NULL OR EXISTS (
          SELECT FROM public.deep_submissions sub
          JOIN public.deep_sessions d ON d.id = sub.session_id
          WHERE sub.id = c.deep_submission_id
            AND d.agent_id = n.agent_id AND d.room_id = s.messenger_room_id
      ))
      AND NOT EXISTS (
          SELECT FROM public.llm_inference_attempts attempt
          JOIN public.llm_inferences inference ON inference.id = attempt.inference_id
          WHERE attempt.id = c.inference_attempt_id AND
                (inference.request -> ($2::text) = 'true'::jsonb
                 OR inference.authority->>'source_kind' = 'goal_tracking')
      )
)
