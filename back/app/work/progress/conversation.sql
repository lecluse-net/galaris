SELECT w.id, a.user_id, jsonb_build_object(
    'id',w.id,'resource_uri','galaris://work/'||w.id::text,
    'label',w.label,'status',w.status,'paused',w.paused,'revision',w.revision,
    '_can_amend',coalesce(w.agent_id=$1 AND w.requester_user_id=a.user_id
        AND EXISTS (SELECT FROM public.messenger_rooms room WHERE room.id=$3 AND room.topic_id IS NOT DISTINCT FROM w.topic_id)
        AND w.message_group_id=$3::uuid::text AND w.message_platform='internal'
        AND w.parent_id IS NULL AND w.plan IS NULL AND w.lease_owner='rust-task-text'
        AND w.status='CREATE' AND (NOT w.paused OR w.data->'pause_reasons'='["user"]'::jsonb) AND NOT w.cancel_requested
        AND w.lease_token IS NULL AND w.attempt_count=0 AND w.data->>'origin'='conversation'
        AND EXISTS(SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id
              AND l.action_key=w.data->>'conversation_action_key'
              AND ((w.source_work_id IS NULL AND l.action_key ~ '^(direct-)?submit:[0-9a-f]{32}$')
                OR (w.source_work_id IS NOT NULL AND l.action_key ~ '^replace:[0-9a-f]{32}$'
                    AND w.data#>>'{_replacement,state}'='confirmed' AND w.data#>>'{_replacement,action_key}'=l.action_key))
              AND l.notification_state='IDLE'),false),
    'last_error',left(coalesce(w.last_error,''),least(1000,$7::int)),
    'result',CASE WHEN $4::uuid IS NOT NULL THEN left(coalesce(w.execution_result->>'result',''),6000) END,
    'updated_at',coalesce(w.updated_at::text,''),
    'objective',left(coalesce(w.objective,''),$7),
    'objective_truncated',coalesce(length(w.objective)>$7,false),
    'progress',CASE WHEN $4 IS NOT NULL AND pg_column_size(w.data->'work_plan')<=100000 THEN w.data->'work_plan' END,
    'working_set',coalesce((
        SELECT jsonb_agg(item) FROM (
            SELECT jsonb_build_object('resource_type',r->'resource_type','role',r->'role',
                'reference',r->'reference','label',coalesce(r->>'label',''),'revision',r->'revision','state','active') AS item
            FROM jsonb_array_elements(CASE WHEN jsonb_typeof(w.data#>'{working_set,resources}')='array'
                THEN w.data#>'{working_set,resources}' ELSE '[]'::jsonb END) r
            WHERE (NOT (r ? 'state') OR r->>'state'='active') AND jsonb_typeof(r->'reference')='string'
            LIMIT $8
        ) links
    ),'[]'::jsonb)
)
FROM public.work w
JOIN public.agents a ON a.id=w.agent_id AND a.deleted_at IS NULL
WHERE w.deleted_at IS NULL AND (w.agent_id=$1 OR w.requester_agent_id=$1
    OR $2='all' OR ($2='team' AND EXISTS(
        SELECT FROM public.agent_teams own JOIN public.agent_teams peer USING(team_id)
        JOIN public.agent_groups g ON g.id=own.team_id AND g.deleted_at IS NULL
        WHERE own.agent_id=$1 AND peer.agent_id=w.agent_id FOR SHARE OF own,peer,g)))
AND (w.id=$4 OR ($4 IS NULL AND w.parent_id IS NULL AND w.message_group_id=$3::uuid::text
    AND EXISTS(SELECT FROM public.messenger_rooms room
        WHERE room.id=$3 AND room.connection_id=w.messenger_connection_id
          AND room.deleted_at IS NULL FOR SHARE OF room)))
AND (NOT $5 OR w.status NOT IN ('SUCCESS','ERROR'))
AND ($9::uuid[] IS NULL OR w.id=ANY($9))
ORDER BY w.updated_at DESC,w.id DESC LIMIT $6
FOR SHARE OF w,a
