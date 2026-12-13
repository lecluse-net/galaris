WITH due AS (
    SELECT goal_id,min(scheduled_at) AS due_at
    FROM (
        SELECT g.id AS goal_id,g.next_cycle_at AS scheduled_at FROM goals g
        WHERE g.cycle_delay_seconds IS NOT NULL AND g.next_cycle_at<=$1
        UNION ALL
        SELECT o.goal_id,o.scheduled_at FROM goal_occurrences o JOIN goals g ON g.id=o.goal_id
        WHERE o.plan_id IS NOT NULL AND o.state='waiting' AND o.scheduled_at<=$1 AND o.expires_at>=$1
          AND g.recurrence IS NOT NULL
        UNION ALL
        SELECT t.goal_id,t.created_at FROM goal_cycle_triggers t JOIN goals g ON g.id=t.goal_id
        JOIN goal_cycles source ON source.id=t.source_cycle_id AND source.goal_id=g.parent_goal_id
        WHERE t.consumed_cycle_id IS NULL
        UNION ALL
        SELECT c.goal_id,coalesce(i.resolved_at,i.created_at) FROM messenger_interactions i
        JOIN work w ON i.metadata->>'work_id'=w.id::text
        JOIN goal_cycles c ON c.work_id=w.id JOIN goals g ON g.id=c.goal_id
        WHERE i.kind='goal_referrer_question' AND i.status='RESOLVED'
          AND i.metadata->>'recovery_cycle_id' IS NULL AND i.resolution->>'text' IS NOT NULL
          AND i.agent_id=g.agent_id AND i.connection_id=g.referrer_connection_id AND i.user_id=g.referrer_user_id
          AND g.referrer_type='MESSENGER' AND i.metadata->>'goal_id'=g.id::text
          AND w.status='ERROR' AND w.deleted_at IS NULL AND w.lease_token IS NULL
          AND g.process_definition_id IS NULL
    ) candidate GROUP BY goal_id
)
SELECT g.id,due.due_at FROM due JOIN goals g ON g.id=due.goal_id
WHERE g.status='ACTIVE' AND g.deleted_at IS NULL AND g.manual_run_requested_at IS NULL
  AND NOT EXISTS(SELECT FROM goal_cycles c WHERE c.goal_id=g.id AND c.verdict IS NULL)
  AND NOT EXISTS(SELECT FROM work w WHERE w.agent_id=g.agent_id AND w.deleted_at IS NULL
        AND w.status IN ('CREATE','DISPATCH','EXEC','PLAN')
        AND (NOT w.paused OR (w.lease_token IS NOT NULL AND w.lease_expires_at>$1)))
  AND ($2::timestamptz IS NULL OR (due.due_at,g.id)>($2,$3))
ORDER BY due.due_at,g.id LIMIT $4
