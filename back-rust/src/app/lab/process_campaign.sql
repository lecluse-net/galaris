SELECT jsonb_build_object('id',c.id,'title',c.title,'code',c.process_code,'status',c.status,
            'mode',coalesce(c.execution_profile->>'mode','live'),
            'dataset_uri','data://'||coalesce(c.dataset_document_id,c.dataset_id),
            'definition_revision',CASE WHEN c.status IN ('completed','failed','cancelled') AND stats.oldest=stats.latest THEN stats.latest END,
            'total',stats.total,'items',coalesce((SELECT jsonb_agg(item ORDER BY item.position) FROM (
                SELECT id,position,status,run_id,evidence FROM lab_process_cases
                WHERE campaign_id=c.id AND deleted_at IS NULL ORDER BY position LIMIT $3 OFFSET $4) item),'[]'::jsonb))
         FROM lab_process_campaigns c CROSS JOIN LATERAL (
           SELECT count(*) total,min((evidence->>'definition_revision')::int) oldest,max((evidence->>'definition_revision')::int) latest
           FROM lab_process_cases WHERE campaign_id=c.id AND deleted_at IS NULL) stats
         WHERE c.id=$1 AND c.owner_agent_id=$2 AND c.deleted_at IS NULL
