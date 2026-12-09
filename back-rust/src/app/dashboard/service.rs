use chrono::NaiveDate;
use serde::{Deserialize, Serialize};
use sqlx::{PgConnection, types::Json};

use super::calendar::Month;

#[derive(Debug, Deserialize, Serialize)]
pub(super) struct Dashboard {
    month: String,
    available_months: Vec<String>,
    totals: Totals,
    previous_totals: Totals,
    daily_usage: Vec<DailyUsage>,
    agents: Vec<AgentUsage>,
}

#[derive(Debug, Deserialize, Serialize)]
struct Totals {
    work_items: i64,
    successful_work_items: i64,
    work_errors: i64,
    llm_calls: i64,
    llm_errors: i64,
    incidents: i64,
    tokens: i64,
    cost: f64,
    inference_cost: f64,
    average_llm_duration: f64,
    work_success_rate: f64,
    llm_success_rate: f64,
}

#[derive(Debug, Deserialize, Serialize)]
struct DailyUsage {
    date: NaiveDate,
    llm_key: String,
    llm_label: String,
    provider_name: String,
    calls: i64,
    errors: i64,
    input_tokens: i64,
    output_tokens: i64,
    tokens: i64,
    cost: f64,
    inference_cost: f64,
}

#[derive(Debug, Deserialize, Serialize)]
struct AgentUsage {
    agent_id: i32,
    agent_name: String,
    job_title: Option<String>,
    has_avatar: bool,
    work_items: i64,
    successful_work_items: i64,
    work_errors: i64,
    llm_calls: i64,
    llm_errors: i64,
    incidents: i64,
    tokens: i64,
    cost: f64,
    average_llm_duration: f64,
    work_success_rate: f64,
}

pub(super) async fn read(
    db: &mut PgConnection,
    month: Month,
    owner: Option<i32>,
) -> Result<Dashboard, sqlx::Error> {
    let Json(report) = sqlx::query_scalar::<_, Json<Dashboard>>(include_str!("read.sql"))
        .bind(owner)
        .bind(month.previous_start)
        .bind(month.start)
        .bind(month.end)
        .bind(month.timezone.name())
        .bind(&month.selected)
        .bind(&month.current)
        .fetch_one(db)
        .await?;
    Ok(report)
}
