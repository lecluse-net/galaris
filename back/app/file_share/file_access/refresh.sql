(keys uuid[]) RETURNS void LANGUAGE plpgsql SET search_path = pg_catalog, public AS $$
BEGIN
    IF coalesce(cardinality(keys),0)=0 THEN RETURN; END IF;
    PERFORM id FROM files WHERE id=ANY(keys) ORDER BY id FOR NO KEY UPDATE;
    WITH RECURSIVE live AS MATERIALIZED (
        SELECT id FROM files WHERE id=ANY(keys) AND backend='disk'
            AND deleted_at IS NULL AND purged_at IS NULL
    ), paths(file_id,task_id,standalone,parent_id,policies) AS (
        SELECT b.file_id,t.id,t.project_id IS NULL,t.parent_id,
            ARRAY[CASE WHEN t.project_id IS NULL THEN t.share_id ELSE p.share_id END]
        FROM task_file_bindings b JOIN live ON live.id=b.file_id
        JOIN project_tasks t ON t.id=b.task_id AND t.deleted_at IS NULL
        LEFT JOIN projects p ON p.id=t.project_id AND p.deleted_at IS NULL
        UNION ALL
        SELECT path.file_id,t.id,path.standalone AND t.project_id IS NULL,t.parent_id,
            CASE WHEN t.project_id IS NULL AND path.standalone
                 THEN array_append(path.policies,t.share_id) ELSE path.policies END
        FROM paths path JOIN project_tasks t ON t.id=path.parent_id WHERE t.deleted_at IS NULL
    ) CYCLE task_id SET cyclic USING visited, task_shares AS (
        SELECT file_id,unnest(policies) AS share_id FROM paths WHERE parent_id IS NULL
    ), chat AS MATERIALIZED (
        SELECT l.file_id,r.id AS room_id,s.id AS service_id,c.agent_id,
            c.active AND s.messenger_config->>'service'='internal' AND EXISTS (SELECT FROM file_aliases x WHERE x.file_id=f.id AND x.uri='chat://'||(
            SELECT string_agg(CASE WHEN byte BETWEEN 48 AND 57 OR byte BETWEEN 65 AND 90
                OR byte BETWEEN 97 AND 122 OR strpos('!$&''()*+,-.;=@_~:',chr(byte))>0
                THEN chr(byte) ELSE '%'||upper(lpad(to_hex(byte),2,'0')) END,'' ORDER BY pos)
            FROM (SELECT convert_to(btrim(r.external_id),'UTF8') AS bytes) loc
            CROSS JOIN LATERAL generate_series(0,octet_length(bytes)-1) pos
            CROSS JOIN LATERAL (SELECT get_byte(bytes,pos) AS byte) b
        )||'/'||f.id) AS shareable
        FROM live JOIN messenger_files f ON f.id=live.id AND f.deleted_at IS NULL
        JOIN messenger_message_files l ON l.file_id=f.id
        JOIN messenger_messages m ON m.id=l.message_id AND m.deleted_at IS NULL
            AND m.connection_id=f.connection_id AND m.platform='internal'
            AND m.metadata->'conversation_output_pending' IS DISTINCT FROM 'true'::jsonb
        JOIN messenger_rooms r ON r.id=m.messenger_room_id AND r.connection_id=f.connection_id
            AND r.deleted_at IS NULL AND r.conversation_type='text'
        JOIN connections c ON c.id=r.connection_id
        JOIN agents agent ON agent.id=c.agent_id AND agent.deleted_at IS NULL
        JOIN services s ON s.id=c.service_id AND s.code='chat'
            AND (m.service_id IS NULL OR m.service_id=s.id)
    ), grants(file_id,user_id,agent_id,source) AS (
        SELECT t.file_id,e.user_id,e.agent_id,'task' FROM task_shares t
        JOIN share_effective_access e USING(share_id)
        UNION ALL
        SELECT a.id,e.user_id,e.agent_id,CASE WHEN a.active AND x.file_id IS NOT NULL
            AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence'])
            AND d.document_format<>'data'
            AND EXISTS (
                SELECT FROM jsonb_array_elements(CASE WHEN jsonb_typeof(d.metadata->'document_attachments')='array'
                     THEN d.metadata->'document_attachments' ELSE '[]'::jsonb END) item
                WHERE item->>'id'=a.id::text AND jsonb_typeof(item->'name')='string'
                  AND jsonb_typeof(item->'media_type')='string'
                  AND CASE WHEN pg_input_is_valid(item->>'size_bytes','bigint')
                           THEN (item->>'size_bytes')::bigint>=0 ELSE false END
                  AND pg_input_is_valid(item->>'created_at','timestamp with time zone')
            )
            THEN 'document' ELSE 'parent' END
        FROM live JOIN document_attachments a ON a.id=live.id
        JOIN documents d ON d.id=a.document_id AND d.deleted_at IS NULL
            AND d.document_format NOT IN ('process','dataset')
        JOIN share_configs cfg ON cfg.id=d.share_id AND cfg.resource_kind='document' AND cfg.deleted_at IS NULL
        JOIN share_effective_access e ON e.share_id=d.share_id
        LEFT JOIN file_aliases x ON x.file_id=a.id AND x.uri='document://'||d.id||'/attachments/'||a.id
        WHERE a.active OR d.metadata->'retained_document_attachments' @> jsonb_build_array(jsonb_build_object('id',a.id))
        UNION ALL
        SELECT file_id,NULL,agent_id,CASE WHEN shareable THEN 'chat' ELSE 'room' END FROM chat
        UNION ALL
        SELECT c.file_id,NULL,u.agent_id,'room' FROM chat c
        JOIN messenger_room_users m ON m.room_id=c.room_id
        JOIN messenger_users u ON u.id=m.user_id AND u.service_id=c.service_id AND u.is_ai AND u.deleted_at IS NULL
        UNION ALL
        SELECT a.file_id,e.user_id,e.agent_id,CASE WHEN x.file_id IS NOT NULL
            AND NOT (d.metadata ?| ARRAY['evidence_validator','source_evidence'])
            AND f.sha256=a.sha256 AND a.uri='file://'||f.id THEN 'document' ELSE 'parent' END
        FROM live JOIN dataset_attachments a ON a.file_id=live.id AND a.deleted_at IS NULL
        JOIN files f ON f.id=a.file_id
        JOIN documents d ON d.id=a.dataset_id AND d.deleted_at IS NULL AND d.document_format='data'
        JOIN share_configs cfg ON cfg.id=d.share_id AND cfg.resource_kind='document' AND cfg.deleted_at IS NULL
        JOIN share_effective_access e ON e.share_id=d.share_id
        LEFT JOIN file_aliases x ON x.file_id=f.id AND x.uri='data://'||d.id||'/attachments/'||a.id
        UNION ALL
        SELECT c.file_id,person.id,NULL,CASE WHEN c.shareable THEN 'chat' ELSE 'room' END FROM chat c
        JOIN messenger_room_users m ON m.room_id=c.room_id
        JOIN messenger_users u ON u.id=m.user_id AND u.service_id=c.service_id AND NOT u.is_ai AND u.deleted_at IS NULL
        JOIN users person ON person.id=u.galaris_user_id OR
            (u.galaris_user_id IS NULL AND u.external_id='user:'||person.id)
        UNION ALL
        SELECT l.file_id,e.user_id,e.agent_id,'process'
        FROM live JOIN process_run_files l ON l.file_id=live.id AND l.deleted_at IS NULL
        JOIN process_runs r ON r.id=l.run_id AND r.deleted_at IS NULL AND r.engine_code='galaris'
        JOIN process_definitions d ON d.id=r.process_id AND d.deleted_at IS NULL AND d.code IS NOT NULL
        JOIN share_configs cfg ON cfg.id=d.share_id AND cfg.resource_kind='process' AND cfg.deleted_at IS NULL
        JOIN share_effective_access e ON e.share_id=d.share_id
        WHERE l.uri='galaris://processes/runs/'||r.id||'/attachments/'||l.file_id
        UNION ALL
        SELECT o.file_id,NULL,o.agent_id,'owner' FROM file_owners o JOIN live ON live.id=o.file_id
    ), effective AS MATERIALIZED (
        SELECT g.file_id,g.user_id,g.agent_id,bool_or(source='task') AS via_task,
            bool_or(source='document') AS via_document,bool_or(source='chat') AS via_chat,
            bool_or(source IN ('parent','document')) AS in_document,
            bool_or(source IN ('room','chat')) AS in_chat,
            bool_or(source='process') AS in_process
        FROM grants g
        WHERE EXISTS (SELECT FROM users WHERE id=g.user_id AND is_active)
           OR EXISTS (SELECT FROM agents WHERE id=g.agent_id AND deleted_at IS NULL)
        GROUP BY g.file_id,g.user_id,g.agent_id
    ), remove_users AS (
        DELETE FROM file_user_access a WHERE a.file_id=ANY(keys)
            AND NOT EXISTS (SELECT FROM effective e WHERE e.file_id=a.file_id AND e.user_id=a.user_id)
    ), remove_agents AS (
        DELETE FROM file_agent_access a WHERE a.file_id=ANY(keys)
            AND NOT EXISTS (SELECT FROM effective e WHERE e.file_id=a.file_id AND e.agent_id=a.agent_id)
    ), update_users AS (
        INSERT INTO file_user_access AS a (file_id,user_id,via_task,via_document,via_chat,in_document,in_chat,in_process)
        SELECT file_id,user_id,via_task,via_document,via_chat,in_document,in_chat,in_process FROM effective WHERE user_id IS NOT NULL
        ON CONFLICT (file_id,user_id) DO UPDATE SET via_task=excluded.via_task,
            via_document=excluded.via_document,via_chat=excluded.via_chat,in_document=excluded.in_document,in_chat=excluded.in_chat,in_process=excluded.in_process
        WHERE (a.via_task,a.via_document,a.via_chat,a.in_document,a.in_chat,a.in_process) IS DISTINCT FROM
              (excluded.via_task,excluded.via_document,excluded.via_chat,excluded.in_document,excluded.in_chat,excluded.in_process)
    )
    INSERT INTO file_agent_access AS a (file_id,agent_id,via_task,via_document,via_chat,in_document,in_chat,in_process)
    SELECT file_id,agent_id,via_task,via_document,via_chat,in_document,in_chat,in_process FROM effective WHERE agent_id IS NOT NULL
    ON CONFLICT (file_id,agent_id) DO UPDATE SET via_task=excluded.via_task,
        via_document=excluded.via_document,via_chat=excluded.via_chat,in_document=excluded.in_document,in_chat=excluded.in_chat,in_process=excluded.in_process
    WHERE (a.via_task,a.via_document,a.via_chat,a.in_document,a.in_chat,a.in_process) IS DISTINCT FROM
          (excluded.via_task,excluded.via_document,excluded.via_chat,excluded.in_document,excluded.in_chat,excluded.in_process);
END $$
