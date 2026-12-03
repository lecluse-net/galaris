, evidence AS (
    SELECT c.*,
           inference.requester_user_id AS inference_user,
           media.task_id AS media_task,
           CASE WHEN pg_input_is_valid(media.authority->>'requester_user_id', 'integer')
                THEN (media.authority->>'requester_user_id')::integer END AS media_user,
           COALESCE(c.source_kind, inference.authority->>'source_kind',
                    media.authority->>'source_kind', receipt.subject_kind, discovery.source_kind) AS kind,
           COALESCE(c.source_ref, inference.authority->>'source_id',
                    media.authority->>'source_id', receipt.subject_id, discovery.source_ref) AS ref
    FROM selected_calls c
    LEFT JOIN public.llm_inference_attempts attempt ON attempt.id = c.inference_attempt_id
    LEFT JOIN public.llm_inferences inference ON inference.id = attempt.inference_id
    LEFT JOIN public.multimedia_generations media ON media.id = c.media_generation_id
    -- A standalone durable API client can set correlation_ref. Its frozen
    -- authority, rather than that label, supplies the attribution evidence.
    LEFT JOIN public.dream_receipts receipt ON inference.id IS NULL AND c.authenticated_user IS NULL
        AND receipt.id = CASE
            WHEN split_part(c.correlation_ref, ':', 1) = 'dream-receipt'
                 AND pg_input_is_valid(split_part(c.correlation_ref, ':', 2), 'uuid')
            THEN split_part(c.correlation_ref, ':', 2)::uuid END
    LEFT JOIN public.contact_discovery_jobs discovery ON inference.id IS NULL AND c.authenticated_user IS NULL
        AND discovery.id = CASE
            WHEN split_part(c.correlation_ref, ':', 1) = 'contact-discovery'
                 AND pg_input_is_valid(split_part(c.correlation_ref, ':', 2), 'uuid')
            THEN split_part(c.correlation_ref, ':', 2)::uuid END
), sources AS (
    SELECT evidence.*,
           CASE WHEN pg_input_is_valid(split_part(ref, ':', 1), 'uuid')
                THEN split_part(ref, ':', 1)::uuid END AS subject
    FROM evidence
), attributed AS (
    SELECT c.id, account.id AS user_id
    FROM sources c
    LEFT JOIN public.lab_evaluation_runs lab ON c.kind = 'lab_run' AND lab.id = c.subject
    LEFT JOIN public.process_runs run ON run.id = COALESCE(
        c.process_run_id, CASE WHEN c.kind = 'process_projection' THEN c.subject END)
    LEFT JOIN public.process_runs root_run ON root_run.id = run.root_run_id
    LEFT JOIN public.tasks task ON task.id = COALESCE(
        lab.requester_task_id, c.task_id, run.task_id, root_run.task_id, c.media_task,
        CASE WHEN c.kind IN ('task', 'task_outcome', 'task_skill_learning') THEN c.subject END)
    LEFT JOIN LATERAL (
        WITH RECURSIVE lineage(id, parent, requester, depth, path) AS (
            SELECT task.id, COALESCE(task.parent_id, task.source_task_id),
                   task.requester_user_id, 0, ARRAY[task.id]
            WHERE task.id IS NOT NULL
            UNION ALL
            SELECT ancestor.id, COALESCE(ancestor.parent_id, ancestor.source_task_id),
                   ancestor.requester_user_id, lineage.depth + 1, lineage.path || ancestor.id
            FROM lineage JOIN public.tasks ancestor ON ancestor.id = lineage.parent
            WHERE ancestor.id <> ALL(lineage.path)
        )
        SELECT requester FROM lineage
        WHERE requester IS NOT NULL
        ORDER BY (parent IS NULL) DESC, depth ASC
        LIMIT 1
    ) mission ON true
    LEFT JOIN public.goals goal ON goal.id = task.goal_id
    LEFT JOIN public.deep_sessions deep ON deep.id = c.deep_session_id
    LEFT JOIN public.conversation_task_links task_link ON task_link.task_id = task.id
    LEFT JOIN public.conversation_rounds round ON round.id = COALESCE(
        c.conversation_round_id, task_link.round_id,
        CASE WHEN c.kind = 'conversation_round' THEN c.subject END)
    LEFT JOIN public.voice_sessions voice ON c.kind = 'voice_session' AND voice.id = c.subject
    LEFT JOIN public.messenger_messages message ON message.id = COALESCE(
        CASE WHEN c.kind = 'message' THEN c.subject END, task.messenger_message_id)
    JOIN public.users account ON account.id = CASE
        WHEN lab.created_by IS NOT NULL THEN lab.created_by
        WHEN root_run.requester_user_id IS NOT NULL THEN root_run.requester_user_id
        WHEN run.requester_user_id IS NOT NULL THEN run.requester_user_id
        WHEN mission.requester IS NOT NULL THEN mission.requester
        WHEN goal.requester_user_id IS NOT NULL THEN goal.requester_user_id
        WHEN c.deep_session_id IS NOT NULL THEN deep.requester_user_id
        WHEN round.id IS NOT NULL OR c.kind = 'conversation_round' THEN round.requester_user_id
        WHEN c.kind = 'voice_session' THEN voice.requester_user_id
        WHEN message.id IS NOT NULL OR c.kind = 'message' THEN
            CASE WHEN message.direction = 'inbound' THEN message.requester_user_id END
        WHEN run.id IS NOT NULL OR c.kind IN ('task', 'task_outcome', 'task_skill_learning', 'process_projection')
            THEN NULL
        WHEN split_part(c.correlation_ref, ':', 1) IN ('dream-receipt', 'contact-discovery')
            AND c.authenticated_user IS NULL
            AND (c.kind IS NOT NULL OR c.inference_user IS NULL) THEN NULL
        ELSE COALESCE(c.authenticated_user, c.inference_user, c.requester_user_id, c.media_user)
    END
)
