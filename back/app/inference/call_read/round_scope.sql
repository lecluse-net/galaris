,
visible AS (
  SELECT c.id FROM supervisable_calls s JOIN public.llm_calls c USING(id)
  JOIN public.conversation_rounds t ON t.id=c.conversation_round_id AND t.voice_session_id IS NULL
  WHERE t.id=$3 AND (c.agent_id IS NULL OR c.agent_id=$4)
    AND (c.work_id IS NULL OR EXISTS (SELECT FROM public.work w WHERE w.id=c.work_id AND w.agent_id=$4))
    AND (c.process_run_id IS NULL OR EXISTS (SELECT FROM public.process_runs p WHERE p.id=c.process_run_id AND p.launcher_agent_id=$4))
    AND (c.deep_session_id IS NULL OR EXISTS (SELECT FROM public.deep_sessions d WHERE d.id=c.deep_session_id AND d.agent_id=$4 AND d.room_id=t.room_id))
    AND (c.deep_submission_id IS NULL OR EXISTS (SELECT FROM public.deep_submissions sub JOIN public.deep_sessions d ON d.id=sub.session_id WHERE sub.id=c.deep_submission_id AND d.agent_id=$4 AND d.room_id=t.room_id))
)
