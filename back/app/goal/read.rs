use serde_json::Value;
use sqlx::PgConnection;
use uuid::Uuid;

/// Work admission must pin the live Goal assigned to this agent before
/// selecting the weekly retrospective execution policy.
pub(crate) async fn lock_work_context(
    db: &mut PgConnection,
    goal: Uuid,
    agent: i32,
) -> Result<bool, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT is_weekly_retrospective FROM public.goals
         WHERE id=$1 AND agent_id=$2 AND deleted_at IS NULL FOR SHARE",
    )
    .bind(goal)
    .bind(agent)
    .fetch_one(db)
    .await
}

pub(super) async fn detail(
    db: &mut PgConnection,
    goal: Uuid,
    user: i32,
    global: bool,
) -> Result<Option<Value>, sqlx::Error> {
    let mut rows = details(db, &[goal], user, global, false).await?;
    Ok(rows.pop())
}

pub(super) async fn projected_detail(
    db: &mut PgConnection,
    goal: Uuid,
    user: i32,
    global: bool,
) -> Result<Option<Value>, sqlx::Error> {
    Ok(details(db, &[goal], user, global, true).await?.pop())
}

pub(super) async fn details(
    db: &mut PgConnection,
    goals: &[Uuid],
    user: i32,
    global: bool,
    projected: bool,
) -> Result<Vec<Value>, sqlx::Error> {
    details_at(db, goals, user, global, projected.then(chrono::Utc::now), View::Operator).await
}

#[derive(Clone, Copy)]
pub(super) enum View {
    Operator,
    // A mutation may transfer the Goal. Resolve its connection only for the new owner.
    Agent(i32),
    Resource,
}

pub(super) async fn details_at(
    db: &mut PgConnection,
    goals: &[Uuid],
    user: i32,
    global: bool,
    reference: Option<chrono::DateTime<chrono::Utc>>,
    view: View,
) -> Result<Vec<Value>, sqlx::Error> {
    if goals.is_empty() {
        return Ok(Vec::new());
    }
    let rows = sqlx::query_as::<_, super::windows::Projection>(
        "SELECT jsonb_build_object(
            'id',g.id,'revision',g.revision,'title',g.title,'description',g.description,
            'tracking_document_id',g.tracking_document_id,'tracking_content',d.content,
            'content_media_type','text/html','content_profile','rich-text','content_profile_version',1,
            'agent_id',g.agent_id,'agent_name',trim(concat_ws(' ',a.first_name,a.last_name)),'agent_code',a.code,
            'category_id', CASE WHEN $4 AND cat.created_by=$2 AND cat.deleted_at IS NULL THEN cat.id END,
            'memory_item_id',g.memory_item_id,'is_weekly_retrospective',g.is_weekly_retrospective,
            'process_definition_id',g.process_definition_id,'requester_user_id',g.requester_user_id,
            'referrer',CASE WHEN g.referrer_type IS NOT NULL THEN jsonb_build_object(
                'type',g.referrer_type,'agent_id',g.referrer_agent_id,'agent_code',ref.code,
                'user_id',g.referrer_user_id,
                'display_name',CASE WHEN ref.id IS NOT NULL THEN trim(concat_ws(' ',ref.first_name,ref.last_name))
                    ELSE coalesce(nullif(g.referrer_display_name,''),g.referrer_user_id,'Agent #'||g.referrer_agent_id::text) END,
                'platform',g.referrer_platform
            ) || CASE WHEN $4 THEN jsonb_build_object('connection_id',g.referrer_connection_id)
                      WHEN g.referrer_connection_id IS NULL THEN '{}'::jsonb
                      ELSE jsonb_build_object('service_code',(
                          SELECT s.code FROM public.connections c JOIN public.services s ON s.id=c.service_id
                          WHERE c.id=g.referrer_connection_id AND ($5::int IS NULL OR c.agent_id=$5)
                      )) END END,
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
        ) AS node,g.schedule,g.schedule_enabled,g.next_cycle_at,
            g.manual_run_requested_at,g.is_weekly_retrospective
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
        WHERE g.id=ANY($1) AND g.deleted_at IS NULL
          AND ($3 OR (a.user_id=$2 AND (g.referrer_agent_id IS NULL OR ref.user_id=$2))) ORDER BY array_position($1,g.id)",
    )
    .bind(goals)
    .bind(user)
    .bind(global)
    .bind(matches!(view, View::Operator))
    .bind(match view { View::Agent(owner) => Some(owner), _ => None })
    .fetch_all(&mut *db)
    .await?;
    let Some(now) = reference.filter(|_| !rows.is_empty()) else {
        return Ok(rows.into_iter().map(|row| row.node).collect());
    };
    let config = super::windows::settings(db).await?;
    Ok(project(rows, &config, now))
}

/// Resolve the live recipient scope independently of the notification payload.
pub(super) async fn deleted_event(
    db: &mut PgConnection,
    id: Uuid,
    user: i32,
    global: bool,
) -> Result<Option<Value>, sqlx::Error> {
    sqlx::query_scalar("SELECT jsonb_build_object('id',g.id,'agent_id',g.agent_id,'referrer_agent_id',g.referrer_agent_id)
        FROM public.goals g JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
        WHERE g.id=$1 AND g.deleted_at IS NOT NULL AND ($3 OR (a.user_id=$2 AND (
               g.referrer_agent_id IS NULL OR EXISTS (SELECT 1 FROM public.agents r
                 WHERE r.id=g.referrer_agent_id AND r.user_id=$2 AND r.deleted_at IS NULL))))")
        .bind(id).bind(user).bind(global).fetch_optional(db).await
}

pub(super) async fn tree(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    config: &super::windows::Runtime,
) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query_as::<_, super::windows::Projection>(
        "SELECT jsonb_build_object(
            'id',g.id,'title',g.title,'parent_goal_id',g.parent_goal_id,'status',g.status,
            'agent_id',g.agent_id,'agent_code',coalesce(a.code,''),
            'agent_name',CASE WHEN a.id IS NULL THEN 'Agent #'||g.agent_id::text
                              ELSE trim(concat_ws(' ',a.first_name,a.last_name)) END,
            'children_count',(SELECT count(*) FROM public.goals child
                              WHERE child.parent_goal_id=g.id AND child.deleted_at IS NULL),
            'cycle_delay_seconds',g.cycle_delay_seconds
         ) AS node,g.schedule,g.schedule_enabled,g.next_cycle_at,
            g.manual_run_requested_at,g.is_weekly_retrospective
         FROM public.goals g
         LEFT JOIN public.agents a ON a.id=g.agent_id AND a.deleted_at IS NULL
         WHERE g.deleted_at IS NULL AND ($2 OR a.user_id=$1)
         ORDER BY g.title,g.id",
    )
    .bind(user)
    .bind(global)
    .fetch_all(db)
    .await?;
    let items = project(rows, config, chrono::Utc::now());
    Ok(serde_json::json!({"total":items.len(),"items":items}))
}

fn project(
    rows: Vec<super::windows::Projection>,
    config: &super::windows::Runtime,
    now: chrono::DateTime<chrono::Utc>,
) -> Vec<Value> {
    let zone = super::retrospective::timezone();
    let mut items = Vec::with_capacity(rows.len());
    for row in rows {
        let next = config.projection(&row, now, zone);
        let mut node = row.node;
        if node.get("manual_run_requested_at").is_some() {
            node["manual_run_requested_at"] = serde_json::json!(row.manual_run_requested_at);
        }
        node["next_cycle_at"] = serde_json::json!(next);
        items.push(node);
    }
    items
}

#[derive(serde::Deserialize)]
pub(super) struct Filters {
    skip: Option<i64>,
    limit: Option<i64>,
    agent_id: Option<i32>,
    status: Option<String>,
    q: Option<String>,
    category_id: Option<i32>,
    #[serde(default)]
    uncategorized: bool,
    is_weekly_retrospective: Option<bool>,
    sort_by: Option<String>,
    #[serde(default)]
    descending: bool,
}

pub(super) async fn page(
    db: &mut PgConnection,
    user: i32,
    global: bool,
    query: Filters,
) -> Result<Value, crate::core::http::ApiError> {
    let skip = query.skip.unwrap_or(0);
    let limit = query.limit.unwrap_or(50);
    if skip < 0
        || !(1..=500).contains(&limit)
        || query.category_id.is_some_and(|v| v < 1)
        || !matches!(query.sort_by.as_deref(), None | Some("agent" | "title"))
        || !matches!(
            query.status.as_deref(),
            None | Some("ACTIVE" | "PAUSED" | "COMPLETED" | "ERROR")
        )
        || query.q.as_deref().is_some_and(|v| v.contains('\0'))
    {
        return Err(crate::core::http::ApiError::new(
            axum::http::StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid Goal filters",
        ));
    }
    let terms = query
        .q
        .as_deref()
        .unwrap_or_default()
        .split_whitespace()
        .map(|term| format!("%{term}%"))
        .collect::<Vec<_>>();
    let (ids, categories, mut result): (Vec<Uuid>, Value, Value) =
        sqlx::query_as(include_str!("page.sql"))
            .bind(user)
            .bind(global)
            .bind(query.sort_by.as_deref() == Some("agent"))
            .bind(query.descending)
            .bind(query.agent_id)
            .bind(query.status)
            .bind(query.is_weekly_retrospective)
            .bind(query.category_id)
            .bind(query.uncategorized)
            .bind(terms)
            .bind(skip)
            .bind(limit)
            .fetch_one(&mut *db)
            .await?;
    let mut items = details(db, &ids, user, global, true).await?;
    for item in &mut items {
        if let Some(fields) = item.as_object_mut() {
            fields.remove("manual_run_requested_at");
            let id = fields["id"].as_str().unwrap_or_default();
            let category = categories[id].clone();
            fields.insert("effective_category_id".into(), category);
        }
    }
    result["items"] = Value::Array(items);
    Ok(result)
}
