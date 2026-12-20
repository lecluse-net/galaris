-- Status is a direct-child property. Percentages count leaves, not branches.
WITH RECURSIVE branch AS (
 SELECT id,parent_id,status_id,progress FROM project_tasks
 WHERE parent_id=$1 AND deleted_at IS NULL AND archived_at IS NULL
 UNION ALL
 SELECT t.id,t.parent_id,t.status_id,t.progress FROM project_tasks t JOIN branch b ON b.id=t.parent_id
 WHERE t.deleted_at IS NULL AND t.archived_at IS NULL
), next AS (
 SELECT CASE WHEN bool_and(s.code='CLOSED') THEN 'CLOSED'
             WHEN bool_and(s.code IN ('CLOSED','DONE')) THEN 'DONE'
             WHEN bool_and(s.code='NEW') THEN 'NEW'
             ELSE 'IN_PROGRESS' END AS status,
        (SELECT floor(avg(l.progress))::smallint FROM branch l WHERE NOT EXISTS(
           SELECT FROM branch c WHERE c.parent_id=l.id)) AS progress
 FROM branch b JOIN project_task_status s ON s.id=b.status_id WHERE b.parent_id=$1
 HAVING count(*)>0
)
UPDATE project_tasks t SET status_id=s.id,progress=n.progress,
 lock_version=t.lock_version+1,updated_at=clock_timestamp(),updated_by=$2,
 completed_at=CASE WHEN n.progress=100 THEN coalesce(t.completed_at,clock_timestamp()) END,
 closed_at=CASE WHEN s.code='CLOSED' THEN coalesce(t.closed_at,clock_timestamp()) END
FROM next n JOIN project_task_status s ON s.code=n.status,
     (SELECT status_id, progress FROM project_tasks WHERE id=$1) previous
WHERE t.id=$1 AND (t.status_id,t.progress) IS DISTINCT FROM (s.id,n.progress)
RETURNING t.id,t.lock_version,t.progress,previous.status_id <> t.status_id AS status_changed,
          previous.progress AS previous_progress
