, attachment_sources AS (
 SELECT DISTINCT ON (f.id) f.id, b.task_id, f.name, f.media_type, f.size_bytes
 FROM task_file_bindings b
 JOIN visible v ON v.id=b.task_id
 JOIN files f ON f.id=b.file_id AND f.deleted_at IS NULL AND f.purged_at IS NULL
 WHERE EXISTS (SELECT FROM file_user_access WHERE file_id=f.id AND user_id=$1 AND via_task)
    OR EXISTS (SELECT FROM file_agent_access WHERE file_id=f.id AND agent_id=$2 AND via_task)
 ORDER BY f.id,(b.attachment_id=f.id) DESC,b.task_id
)
