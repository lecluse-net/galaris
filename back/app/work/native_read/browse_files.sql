 SELECT jsonb_build_object('id',w.id,'label',w.label,'revision',w.revision,'status',w.status,
    'paused',w.paused,'agent_id',w.agent_id,'requester_agent_id',w.requester_agent_id,
    'created_at',w.created_at,'updated_at',w.updated_at,'resource_uri','galaris://work/'||w.id)
 || CASE WHEN $2::text IS NULL THEN '{}'::jsonb ELSE
    jsonb_build_object('objective',w.objective,'objective_media_type',w.objective_media_type,
      'content_profile','rich-text','content_profile_version',1,'feedback',w.feedback,
      'cost',w.cost,'effort',w.effort,'ai',w.ai,'auto_approve',w.auto_approve,'goal_id',w.goal_id,
      'topic_id',w.topic_id,'parent_id',w.parent_id,'source_work_id',w.source_work_id,
      'forced_route',w.forced_route,'forced_effort',w.forced_effort,'reasoning_effort_override',w.reasoning_effort_override,
      'requester_user_id',w.requester_user_id,'messenger_message_id',w.messenger_message_id,
      'message_platform',w.message_platform,'message_group_id',w.message_group_id,'plan',w.plan)
    END
 FROM public.work w WHERE w.deleted_at IS NULL AND (w.agent_id=$1 OR w.requester_agent_id=$1)
    AND ($2::text IS NULL OR w.id=$2::text::uuid)
    AND ($3='' OR strpos(lower(w.label),lower($3))>0 OR strpos(lower(w.objective),lower($3))>0
       OR strpos(lower(w.feedback),lower($3))>0 OR strpos(w.id::text,lower($3))>0)
 ORDER BY w.updated_at DESC,w.created_at DESC,w.id DESC OFFSET $4 LIMIT $5
