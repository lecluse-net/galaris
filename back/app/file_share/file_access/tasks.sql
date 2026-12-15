-- Historical pasted URIs have no binding. Only uploads and validated shares retain bytes.
SELECT a.id AS attachment_id, a.task_id, a.comment_id, b.file_id
FROM project_task_attachments a
JOIN file_aliases b ON b.uri = CASE WHEN a.resource_uri = 'file://'||a.id
    THEN a.resource_uri ELSE 'task-attachment://'||a.id END
    AND a.resource_uri = 'file://'||b.file_id
WHERE a.deleted_at IS NULL AND (a.comment_id IS NULL OR EXISTS (
    SELECT FROM project_task_comments c WHERE c.id=a.comment_id AND c.deleted_at IS NULL
))
