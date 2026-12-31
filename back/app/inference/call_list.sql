, visible AS MATERIALIZED (
    SELECT c.id FROM supervisable_calls c
    WHERE ($3::uuid IS NULL OR c.id = $3)
      AND ($4::uuid IS NULL OR c.work_id = $4)
      AND ($5::uuid[] IS NULL OR c.work_id = ANY($5))
      AND ($6::uuid[] IS NULL OR c.agent_run_id = ANY($6))
      AND ($7::uuid IS NULL OR c.work_attempt_id = $7)
      AND ($8::uuid IS NULL OR c.conversation_round_id = $8)
      AND ($9::uuid IS NULL OR c.process_run_id = $9)
      AND ($10::uuid IS NULL OR EXISTS (
          SELECT FROM public.deep_sessions d WHERE d.id = c.deep_session_id AND d.room_id = $10
      ))
      -- A contextual Work reference alone does not make a Process call part of the Work pipeline.
      AND (($4 IS NULL AND $5 IS NULL)
        OR (c.correlation_ref IS NULL AND c.process_run_id IS NULL)
        -- A Work decision carries its profile selector as its correlation.
        OR ((c.correlation_ref IS NULL OR c.work_attempt_id IS NOT NULL)
            AND c.purpose IN ('agent.exec','agent.execution','agent.dispatch','agent.planning',
                              'agent.planning_recovery','agent.synthesis'))
        OR (c.work_attempt_id IS NOT NULL AND c.correlation_ref =
            concat('work:', c.work_id, ':attempt:', c.work_attempt_id)))
    ORDER BY c.started_at DESC, c.id DESC
    LIMIT $11
)
