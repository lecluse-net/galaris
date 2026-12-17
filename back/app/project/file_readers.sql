(project_key integer, task_key integer, extra uuid[]) RETURNS jsonb
LANGUAGE plpgsql VOLATILE SET search_path = pg_catalog, public AS $$
DECLARE
    keys uuid[];
BEGIN
    -- Take file locks in refresh_file_access order. The next statement needs
    -- a fresh snapshot after a concurrent owner of one of those locks commits.
    WITH RECURSIVE affected(id) AS (
        SELECT id FROM project_tasks WHERE project_id=project_key OR id=task_key
        UNION SELECT t.id FROM project_tasks t JOIN affected a ON a.id=t.parent_id
    )
    SELECT ARRAY(
        SELECT id FROM files WHERE id IN (
            SELECT b.file_id FROM task_file_bindings b JOIN affected t ON t.id=b.task_id
            UNION SELECT unnest(extra)
        ) ORDER BY id FOR NO KEY UPDATE
    ) INTO keys;

    -- Include files without current readers, e.g. a link being detached.
    RETURN (
        WITH readers AS (
            SELECT file_id,false AS agent,user_id AS person,via_task,via_document,via_chat,false AS owned
            FROM file_user_access WHERE file_id=ANY(keys) AND (via_task OR via_document OR via_chat)
            UNION ALL
            SELECT a.file_id,true,a.agent_id,a.via_task,a.via_document,a.via_chat,o.agent_id IS NOT NULL
            FROM file_agent_access a LEFT JOIN file_owners o USING(file_id,agent_id)
            WHERE a.file_id=ANY(keys) AND (a.via_task OR a.via_document OR a.via_chat OR o.agent_id IS NOT NULL)
        ), snapshot AS (
            SELECT f.id,
                CASE WHEN lower(btrim(split_part(f.media_type,';',1)))='application/pdf' THEN f.sha256 END AS pdf,
                jsonb_agg(jsonb_build_array(r.agent,r.person,r.via_task,r.via_document,r.via_chat,r.owned))
                    FILTER (WHERE r.person IS NOT NULL) AS grants
            FROM files f LEFT JOIN readers r ON r.file_id=f.id WHERE f.id=ANY(keys)
            GROUP BY f.id
        )
        SELECT coalesce(jsonb_agg(jsonb_build_array(id,pdf,coalesce(grants,'[]'::jsonb))),'[]'::jsonb)
        FROM snapshot
    );
END
$$
