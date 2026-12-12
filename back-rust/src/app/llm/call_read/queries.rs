use super::*;

const LIST: &str = concat!(
    include_str!("../call_visibility.sql"),
    include_str!("../call_list.sql"),
    include_str!("../physical_call_projection.sql"),
    "ORDER BY c.started_at, c.id",
);
const HISTORY: &str = concat!(
    include_str!("../call_visibility.sql"),
    include_str!("../call_history.sql"),
    ", visible AS MATERIALIZED (SELECT id FROM history ORDER BY started_at DESC, id DESC LIMIT $7 OFFSET $8) ",
    include_str!("../physical_call_projection.sql"),
    "ORDER BY c.started_at DESC, c.id DESC",
);
const TOTALS: &str = concat!(
    include_str!("../call_visibility.sql"),
    include_str!("../call_history.sql"),
    include_str!("../call_totals.sql"),
);

#[derive(Default)]
pub(in crate::app::llm) struct Selection {
    pub id: Option<Uuid>,
    pub work_id: Option<Uuid>,
    pub work_ids: Option<Vec<Uuid>>,
    pub agent_run_ids: Option<Vec<Uuid>>,
    pub attempt: Option<Uuid>,
    pub round: Option<Uuid>,
    pub process: Option<Uuid>,
    pub room: Option<Uuid>,
    pub limit: Option<i64>,
}

pub(in crate::app::llm) async fn list(
    db: &mut PgConnection,
    owner: Option<i32>,
    query: Selection,
) -> Result<Vec<CallRead>, sqlx::Error> {
    let calls = sqlx::query_as::<_, RawCall>(LIST)
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(query.id)
        .bind(query.work_id)
        .bind(query.work_ids)
        .bind(query.agent_run_ids)
        .bind(query.attempt)
        .bind(query.round)
        .bind(query.process)
        .bind(query.room)
        .bind(query.limit.unwrap_or(50))
        .fetch_all(db)
        .await?;
    Ok(calls.into_iter().map(RawCall::public).collect())
}

#[derive(Serialize, FromRow)]
struct Totals {
    #[serde(skip)]
    total: i64,
    running: i64,
    completed: i64,
    errors: i64,
    total_cost: f64,
    total_inference_cost: f64,
}

#[derive(Serialize)]
pub(in crate::app::llm) struct Page {
    items: Vec<CallRead>,
    page: i64,
    page_size: i64,
    total: i64,
    summary: Totals,
}

pub(in crate::app::llm) struct History {
    pub page: i64,
    pub size: i64,
    pub offset: i64,
    pub from: Option<NaiveDate>,
    pub to: Option<NaiveDate>,
    pub room: Option<Uuid>,
    pub errors: bool,
}

pub(in crate::app::llm) async fn history(
    db: &mut PgConnection,
    owner: Option<i32>,
    query: History,
) -> Result<Page, sqlx::Error> {
    let summary = sqlx::query_as::<_, Totals>(TOTALS)
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(query.from)
        .bind(query.to)
        .bind(query.room)
        .bind(query.errors)
        .fetch_one(&mut *db)
        .await?;
    let calls = sqlx::query_as::<_, RawCall>(HISTORY)
        .bind(owner)
        .bind(PRIVATE_REQUEST_FIELD)
        .bind(query.from)
        .bind(query.to)
        .bind(query.room)
        .bind(query.errors)
        .bind(query.size)
        .bind(query.offset)
        .fetch_all(db)
        .await?;
    Ok(Page {
        items: calls.into_iter().map(RawCall::public).collect(),
        page: query.page,
        page_size: query.size,
        total: summary.total,
        summary,
    })
}

pub(in crate::app::llm) async fn preview(
    db: &mut PgConnection,
    owner: Option<i32>,
) -> Result<std::collections::BTreeMap<String, i64>, sqlx::Error> {
    let days = crate::core::params::stored_value_in(&mut *db, "LLM_TRACE_RETENTION_DAYS")
        .await?
        .and_then(|v| v.trim().parse::<i64>().ok())
        .filter(|n| (1..=7).contains(n))
        .unwrap_or(7);
    let cutoff = Utc::now() - chrono::Duration::days(days);
    let counts = sqlx::query_as::<_, (String, i64)>(concat!(
        include_str!("../call_visibility.sql"),
        include_str!("../call_retention.sql"),
        "SELECT reason,count(*) FROM classified GROUP BY reason",
    ))
    .bind(owner)
    .bind(PRIVATE_REQUEST_FIELD)
    .bind(cutoff)
    .fetch_all(db)
    .await?;
    Ok(counts.into_iter().collect())
}
