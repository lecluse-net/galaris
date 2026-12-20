SELECT g.id AS goal,c.id AS cycle,w.id AS work,w.revision AS work_revision,w.updated_at AS work_updated_at,
       CASE WHEN c.lease_token IS NULL OR (c.lease_owner=$1 AND EXISTS(
                 SELECT FROM public.llm_inferences i WHERE i.id=c.lease_token
                    AND i.status IN ('completed','failed','interrupted','stopped')
            )) THEN statement_timestamp() ELSE c.lease_expires_at END AS due_at,
       c.lease_owner=$2 AS reconsider
FROM public.goal_cycles c JOIN public.goals g ON g.id=c.goal_id
JOIN public.work w ON w.id=c.work_id AND w.goal_id=g.id
WHERE g.deleted_at IS NULL AND c.verdict IS NULL AND c.status IN ('RUNNING','JUDGING')
  AND w.deleted_at IS NULL AND w.status IN ('SUCCESS','ERROR')
  AND w.lease_token IS NULL AND NOT w.cancel_requested
