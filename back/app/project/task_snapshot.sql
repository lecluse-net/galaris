jsonb_build_object(
    'title',t.title,'priority',t.priority,'status',s.code,'progress',t.progress,
    'tracker_id',t.tracker_id,'category_id',t.category_id,
    'owner_user_id',t.owner_user_id,'owner_agent_id',t.owner_agent_id,
    'start_date',t.start_date,'due_date',t.due_date,'archived_at',t.archived_at,
    'completed_at',t.completed_at,'closed_at',t.closed_at
)
