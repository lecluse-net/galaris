INSERT INTO public.work (
    id,label,objective,objective_media_type,status,paused,ai,cost,effort,feedback,
    forced_route,forced_effort,reasoning_effort_override,agent_id,requester_user_id,
    created_by,updated_by,data,project_task_id,topic_id,goal_id,requester_agent_id,
    parent_id,source_work_id,contact_memory_item_id,messenger_connection_id,
    message_platform,message_group_id,messages,dispatch_result,execution_result,plan,
    lifecycle_timing)
VALUES (
    $1,$2,$3,'text/html',$18::text::workstatus,$4,$5,$6,$7,$8,$9,$10,$11,
    $12,$13,$13,$13,$14,$15,$16,$17,$19,$20,$21,$22,$23,$24,$25,$26,$27,$28,$29,
    jsonb_build_object('since',statement_timestamp(),'observed_since',statement_timestamp(),
        'enqueued_at',statement_timestamp(),'state',$30::text,'phase',$18::text,
        'until',NULL,'seconds','{}'::jsonb,'phases','{}'::jsonb))
