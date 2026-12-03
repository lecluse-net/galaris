//! Filter the visible Goal hierarchy before pagination and aggregate the whole result.

use galaris_database::{Error, PgConnection, Row, query};
use serde::{Deserialize, Serialize};

#[derive(Default)]
pub struct Filters {
    pub agent_id: Option<i64>,
    pub status: Option<String>,
    pub terms: Vec<String>,
    pub category_id: Option<i64>,
    pub uncategorized: bool,
    pub is_weekly_retrospective: Option<bool>,
    pub sort_by_agent: bool,
    pub descending: bool,
}

#[derive(Deserialize)]
pub struct Item {
    pub id: String,
    pub effective_category_id: Option<i32>,
}

#[derive(Serialize)]
pub struct Summary {
    pub active: i64,
    pub paused: i64,
    pub completed: i64,
    pub errors: i64,
    pub total_cost: f64,
}

pub struct Page {
    pub items: Vec<Item>,
    pub total: i64,
    pub summary: Summary,
}

/// `tracking_match` is the Document owner's static, parameterized predicate.
/// It consumes the scoped Goal's tracking UUID and one already bound ILIKE
/// pattern. Filters and untrusted text are never interpolated into the SQL.
pub async fn read(
    db: &mut PgConnection,
    user: i32,
    codes: &[String],
    filters: Filters,
    skip: i64,
    limit: i64,
    tracking_match: &'static str,
) -> Result<Page, Error> {
    let order = if filters.descending { "DESC" } else { "ASC" };
    let key = if filters.sort_by_agent {
        "CASE WHEN agent.id IS NOT NULL THEN lower(concat_ws(' ',agent.first_name,agent.last_name)) END"
    } else {
        "lower(goal.title)"
    };
    let sql = format!(
        "WITH RECURSIVE visible_nodes AS MATERIALIZED (
            SELECT goal.id, goal.parent_goal_id, owned.id AS category_id,
                   row_number() OVER (ORDER BY {key} {order} NULLS LAST,lower(goal.title),goal.id) AS position
              FROM public.goals AS goal
              LEFT JOIN public.agents AS agent ON agent.id=goal.agent_id AND agent.deleted_at IS NULL
              LEFT JOIN public.agents AS referrer ON referrer.id=goal.referrer_agent_id AND referrer.deleted_at IS NULL
              LEFT JOIN public.goal_categories AS owned ON owned.id=goal.category_id
                  AND owned.created_by=$1 AND owned.deleted_at IS NULL
             WHERE goal.deleted_at IS NULL
               AND ($2 OR (agent.user_id=$1 AND (goal.referrer_agent_id IS NULL OR referrer.user_id=$1)))
        ), hierarchy(id, effective_category_id, sort_path) AS (
            SELECT node.id, CASE WHEN node.parent_goal_id IS NULL THEN node.category_id END, ARRAY[node.position]
              FROM visible_nodes node
             WHERE NOT EXISTS (SELECT 1 FROM visible_nodes parent WHERE parent.id=node.parent_goal_id)
            UNION ALL
            SELECT node.id,parent.effective_category_id,parent.sort_path || node.position
              FROM visible_nodes node JOIN hierarchy parent ON parent.id=node.parent_goal_id
        ), filtered AS MATERIALIZED (
            SELECT goal.id,goal.status,tree.effective_category_id,tree.sort_path
              FROM visible_nodes node JOIN public.goals AS goal ON goal.id=node.id
              LEFT JOIN hierarchy tree ON tree.id=goal.id
              LEFT JOIN public.agents AS agent ON agent.id=goal.agent_id AND agent.deleted_at IS NULL
              LEFT JOIN public.agents AS referrer ON referrer.id=goal.referrer_agent_id AND referrer.deleted_at IS NULL
             WHERE ($3::bigint IS NULL OR goal.agent_id=$3)
               AND ($4::text IS NULL OR goal.status=$4::text::public.goalstatus)
               AND ($5::bigint IS NULL OR tree.effective_category_id=$5)
               AND ($5::bigint IS NOT NULL OR NOT $6 OR tree.effective_category_id IS NULL)
               AND ($7::boolean IS NULL OR goal.is_weekly_retrospective=$7)
               AND (cardinality($8::text[])=0 OR agent.id IS NOT NULL AND NOT EXISTS (
                    SELECT 1 FROM unnest($8::text[]) AS term(pattern)
                     WHERE NOT coalesce((goal.title ILIKE term.pattern OR goal.description ILIKE term.pattern
                            OR agent.first_name ILIKE term.pattern OR agent.last_name ILIKE term.pattern
                            OR agent.code ILIKE term.pattern OR agent.job_title ILIKE term.pattern
                            OR goal.referrer_display_name ILIKE term.pattern
                            OR goal.referrer_user_id ILIKE term.pattern OR goal.referrer_platform ILIKE term.pattern
                            OR referrer.first_name ILIKE term.pattern OR referrer.last_name ILIKE term.pattern
                            OR referrer.code ILIKE term.pattern OR referrer.job_title ILIKE term.pattern
                            OR ({tracking_match})), false)
               ))
        ), ordering AS (
            SELECT filtered.id,filtered.effective_category_id,row_number() OVER (ORDER BY
                     category.label IS NULL,lower(category.label),category.label,filtered.effective_category_id,
                     filtered.sort_path NULLS LAST,filtered.id) AS rank
              FROM filtered LEFT JOIN public.goal_categories category ON category.id=filtered.effective_category_id
        ), page AS (
            SELECT * FROM ordering ORDER BY rank OFFSET $9 LIMIT $10
        ), counts AS (
            SELECT count(*) AS total,count(*) FILTER (WHERE status='ACTIVE') AS active,
                   count(*) FILTER (WHERE status='PAUSED') AS paused,
                   count(*) FILTER (WHERE status='COMPLETED') AS completed,
                   count(*) FILTER (WHERE status='ERROR') AS errors
              FROM filtered
        ), costs AS (
            SELECT coalesce(sum((CASE WHEN cycle.task_finished_at IS NULL
                             THEN coalesce(task.cost,cycle.task_cost,0.0) ELSE cycle.task_cost END)+cycle.judge_cost),0.0) AS total_cost
              FROM filtered JOIN public.goal_cycles cycle ON cycle.goal_id=filtered.id
              LEFT JOIN public.tasks task ON task.id=cycle.task_id AND task.deleted_at IS NULL
        )
        SELECT counts.*,costs.total_cost,coalesce((SELECT jsonb_agg(
                  jsonb_build_object('id',id,'effective_category_id',effective_category_id) ORDER BY rank)
                  FROM page),'[]'::jsonb) AS items
          FROM counts CROSS JOIN costs"
    );
    let global = codes.iter().any(|code| code == "AGENT_MANAGE_ALL");
    let patterns = filters
        .terms
        .into_iter()
        .map(|term| format!("%{term}%"))
        .collect::<Vec<_>>();
    let row = query(&sql)
        .bind(user)
        .bind(global)
        .bind(filters.agent_id)
        .bind(filters.status)
        .bind(filters.category_id)
        .bind(filters.uncategorized)
        .bind(filters.is_weekly_retrospective)
        .bind(patterns)
        .bind(skip)
        .bind(limit)
        .fetch_one(db)
        .await?;
    Ok(Page {
        items: serde_json::from_value(row.try_get("items")?)
            .map_err(|_| Error::Protocol("invalid Goal page result".into()))?,
        total: row.try_get("total")?,
        summary: Summary {
            active: row.try_get("active")?,
            paused: row.try_get("paused")?,
            completed: row.try_get("completed")?,
            errors: row.try_get("errors")?,
            total_cost: row.try_get("total_cost")?,
        },
    })
}
