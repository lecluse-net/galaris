WITH choices AS (
    SELECT jsonb_build_object('id',id,'label',label,'code',code,'model',llm_name) AS model,
           label,service_capabilities AS capabilities
    FROM llms WHERE deleted_at IS NULL
), selected AS (
    SELECT hi.id AS lab, coalesce(decision.id,lo.id) AS dispatcher
    FROM llm_profiles p
    LEFT JOIN llms hi ON hi.id=p.text_high_llm_id AND hi.deleted_at IS NULL
    LEFT JOIN llms lo ON lo.id=p.text_low_llm_id AND lo.deleted_at IS NULL
    LEFT JOIN llms decision ON decision.id=p.decision_llm_id AND decision.deleted_at IS NULL
    WHERE p.id=$1
)
SELECT jsonb_build_object('lab_llm_id',(SELECT lab FROM selected),
    'dispatcher_llm_id',(SELECT dispatcher FROM selected),
    'llms',coalesce(jsonb_agg(model ORDER BY label) FILTER (WHERE capabilities ? 'chat'),'[]'),
    'decision_llms',coalesce(jsonb_agg(model ORDER BY label) FILTER (WHERE capabilities ? 'decision'),'[]'))
FROM choices
