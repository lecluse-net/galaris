SELECT share_id, owner_user_id, owner_agent_id FROM documents WHERE deleted_at IS NULL
UNION ALL SELECT share_id, user_id, NULL FROM document_tags WHERE deleted_at IS NULL
UNION ALL SELECT share_id, owner_user_id, owner_agent_id FROM datasets WHERE deleted_at IS NULL
UNION ALL SELECT share_id, owner_user_id, NULL FROM projects WHERE deleted_at IS NULL
-- Project tasks use their project's share. Only historical standalone tasks have their own policy.
UNION ALL SELECT share_id, owner_user_id, owner_agent_id FROM project_tasks
    WHERE project_id IS NULL AND deleted_at IS NULL
UNION ALL SELECT share_id, owner_user_id, agent_id FROM process_definitions p
    WHERE deleted_at IS NULL AND (
        EXISTS (SELECT FROM users u WHERE u.id=p.owner_user_id AND u.is_active)
        OR EXISTS (SELECT FROM agents a WHERE a.id=p.agent_id AND a.deleted_at IS NULL)
    )
UNION ALL SELECT r.share_id, c.user_id, c.agent_id
    FROM connection_resource_shares r JOIN connections c ON c.id=r.connection_id
