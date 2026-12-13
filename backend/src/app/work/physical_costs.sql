, links AS (
            SELECT DISTINCT link.round_id,link.work_id FROM public.conversation_work_links link
            JOIN allowed w ON w.id=link.work_id
            WHERE NOT EXISTS (SELECT FROM public.conversation_work_links other
                              WHERE other.round_id=link.round_id AND other.work_id<>link.work_id)
        ), mapped AS (
            SELECT a.id AS work_id,c.id AS call_id FROM allowed a JOIN public.llm_calls c ON c.work_id=a.id
            UNION ALL
            SELECT l.work_id,c.id FROM links l JOIN public.llm_calls c ON c.conversation_round_id=l.round_id
             WHERE c.work_id IS NULL AND c.purpose IN ('conversation.work_objective','conversation.task_objective')
        )
        SELECT a.id AS work_id,a.duration_seconds,c.id AS call_id,c.purpose,c.status,c.cost,c.inference_cost,
            c.cost_estimated,c.is_subscription,c.usage->'_galaris_cost' AS evidence,
            (SELECT count(*) FROM allowed) <> (SELECT count(*) FROM lineage) AS restricted
        FROM allowed a LEFT JOIN mapped m ON m.work_id=a.id LEFT JOIN public.llm_calls c ON c.id=m.call_id
        ORDER BY c.started_at,c.id,a.id
