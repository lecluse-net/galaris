WITH campaign AS (
    SELECT c.id,c.title,c.process_code,c.status,c.execution_profile,c.dataset_document_id,c.dataset_id,
           ($2::integer IS NOT NULL OR $5::integer IS NULL OR c.owner_user_id IS NOT DISTINCT FROM $5
            OR EXISTS (SELECT FROM agents a
                WHERE a.id=c.owner_agent_id AND a.user_id=$5 AND a.deleted_at IS NULL)) AS allowed
    FROM lab_process_campaigns c
    WHERE c.id=$1 AND ($2 IS NULL OR c.owner_agent_id=$2) AND c.deleted_at IS NULL
)
SELECT CASE WHEN c.allowed THEN jsonb_build_object('id',c.id,'title',c.title,'code',c.process_code,'status',c.status,
            'mode',coalesce(c.execution_profile->>'mode','live'),
            'dataset_uri','data://'||coalesce(c.dataset_document_id,c.dataset_id),
            'definition_revision',CASE WHEN c.status IN ('completed','failed','cancelled') AND stats.oldest=stats.latest THEN stats.latest END,
            'total',stats.total,'items',coalesce((SELECT jsonb_agg(item ORDER BY item.position) FROM (
                SELECT id,position,status,run_id,evidence FROM lab_process_cases
                WHERE campaign_id=c.id AND deleted_at IS NULL ORDER BY position LIMIT $3 OFFSET $4) item),'[]'::jsonb)) END
         FROM campaign c LEFT JOIN LATERAL (
           SELECT count(*) total,min((evidence->>'definition_revision')::int) oldest,max((evidence->>'definition_revision')::int) latest
           FROM lab_process_cases WHERE campaign_id=c.id AND deleted_at IS NULL) stats ON c.allowed
