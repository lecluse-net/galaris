use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

pub(super) async fn detail(
    db: &mut PgConnection,
    goal: Uuid,
    user: i32,
    global: bool,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT jsonb_build_object(
            'id',g.id,'revision',g.revision,'title',g.title,'description',g.description,
            'tracking_document_id',g.tracking_document_id,'tracking_content',d.content,
            'content_media_type','text/html','content_profile','rich-text','content_profile_version',1,
            'agent_id',g.agent_id,'agent_name',trim(concat_ws(' ',a.first_name,a.last_name)),'agent_code',a.code,
            'category_id', CASE WHEN cat.created_by=$2 AND cat.deleted_at IS NULL THEN cat.id END,
            'memory_item_id',g.memory_item_id,'is_weekly_retrospective',g.is_weekly_retrospective,
            'process_definition_id',g.process_definition_id,'requester_user_id',g.requester_user_id,
            'referrer',CASE WHEN g.referrer_type IS NOT NULL THEN jsonb_build_object(
                'type',g.referrer_type,'agent_id',g.referrer_agent_id,'agent_code',ref.code,
                'connection_id',g.referrer_connection_id,'user_id',g.referrer_user_id,
                'display_name',coalesce(g.referrer_display_name,''),'platform',g.referrer_platform
            ) END,
            'parent_goal_id',g.parent_goal_id,'parent_title',parent.title,'children_count',children.total,
            'cycle_delay_seconds',g.cycle_delay_seconds,'recurrence',g.recurrence,
            'schedule_enabled',g.schedule_enabled,'schedule',g.schedule,'referrer_max_reminders',g.referrer_max_reminders,
            'status',g.status,'pause_reason',g.pause_reason,'next_cycle_at',g.next_cycle_at,
            'manual_run_requested_at',g.manual_run_requested_at,
            'completed_at',g.completed_at,'last_error',g.last_error,
            'created_at',g.created_at,'created_by',g.created_by,'updated_at',g.updated_at,'updated_by',g.updated_by
        ) || jsonb_build_object(
            'cycle_count',metrics.total,'work_cost',metrics.work_cost,'evaluation_cost',metrics.judge_cost,
            'total_cost',metrics.work_cost+metrics.judge_cost,
            'current_work_id', CASE WHEN last.verdict IS NULL THEN last.work_id END,
            'current_process_run_reference', CASE WHEN last.verdict IS NULL THEN last.process_run_reference END,
            'last_work_finished_at', metrics.finished,'last_cycle_finished_at',metrics.cycle_finished,
            'last_verdict',last.verdict
        )
        FROM public.goals g
        JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
        JOIN public.documents d ON d.id=g.tracking_document_id AND d.owner_agent_id=g.agent_id
            AND d.deletion_protected AND d.deleted_at IS NULL AND d.content IS NOT NULL AND d.media_type='text/html'
        LEFT JOIN public.goal_categories cat ON cat.id=g.category_id
        LEFT JOIN public.agents ref ON ref.id=g.referrer_agent_id AND ref.deleted_at IS NULL
        LEFT JOIN public.goals parent ON parent.id=g.parent_goal_id AND parent.deleted_at IS NULL
            AND ($3 OR EXISTS (SELECT 1 FROM public.agents pa
                               WHERE pa.id=parent.agent_id AND pa.user_id=$2 AND pa.deleted_at IS NULL))
        CROSS JOIN LATERAL (
            SELECT count(*) AS total FROM public.goals x WHERE x.parent_goal_id=g.id AND x.deleted_at IS NULL
        ) children
        CROSS JOIN LATERAL (
            SELECT count(*) AS total,
                coalesce(sum(CASE WHEN c.work_finished_at IS NULL THEN coalesce(w.cost,c.work_cost)
                                  ELSE c.work_cost END),0) AS work_cost,
                coalesce(sum(c.judge_cost),0) AS judge_cost,
                max(c.work_finished_at) AS finished,
                max(coalesce(c.process_finished_at,c.work_finished_at)) AS cycle_finished
            FROM public.goal_cycles c LEFT JOIN public.work w ON w.id=c.work_id AND w.deleted_at IS NULL
            WHERE c.goal_id=g.id
        ) metrics
        LEFT JOIN LATERAL (
            SELECT c.verdict,c.work_id,c.process_run_reference FROM public.goal_cycles c
            WHERE c.goal_id=g.id ORDER BY c.sequence DESC LIMIT 1
        ) last ON true
        WHERE g.id=$1 AND g.deleted_at IS NULL
          AND ($3 OR (a.user_id=$2 AND (g.referrer_agent_id IS NULL OR ref.user_id=$2)))",
    )
    .bind(goal)
    .bind(user)
    .bind(global)
    .fetch_optional(db)
    .await
}
