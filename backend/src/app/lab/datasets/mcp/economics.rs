use crate::app::llm::cost::correlated;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

pub(super) async fn report(
    db: &mut PgConnection,
    id: Uuid,
    run: &Value,
) -> Result<Value, sqlx::Error> {
    let rows = sqlx::query_as::<
        _,
        (
            Uuid,
            f64,
            bool,
            Option<String>,
            Option<f64>,
            Value,
            Option<Value>,
        ),
    >(
        "SELECT id,cost,coalesce(error,'')<>'',verdict,score_percent,score_details,judge_output
         FROM lab_evaluation_run_cases WHERE run_id=$1 AND deleted_at IS NULL",
    )
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    let count = rows.len();
    let (mut successes, mut failed, mut unverified) = (0usize, 0usize, 0usize);
    let mut entries = Vec::new();
    for (key, cost, error, verdict, score, mut details, judgment) in rows {
        let judge = judgment.unwrap_or_default();
        if error || details["candidate_status"] == "failed" {
            failed += 1;
        } else if details["candidate_status"] == "completed"
            && details["judge_status"] == "completed"
            && judge["rubric_version"]
                .as_str()
                .is_some_and(|s| !s.is_empty())
            && score.is_some()
            && let Some(checks) = details["checks"].as_array()
            && !checks.is_empty()
            && let Some(critical) = judge["critical_failures"].as_array()
            && matches!(verdict.as_deref(), Some("pass" | "fail"))
        {
            if verdict.as_deref() == Some("pass") {
                if critical.is_empty() && checks.iter().all(|c| c["passed"] == true) {
                    successes += 1;
                } else {
                    unverified += 1;
                }
            }
        } else {
            unverified += 1;
        }
        entries.push((
            key,
            cost,
            if error { "error" } else { "completed" }.to_owned(),
            details
                .get_mut("candidate_cost_accounting")
                .map(Value::take),
        ));
    }
    let candidate = correlated(db, &format!("lab://run/{id}/candidate/"), entries).await?;
    let judgments=sqlx::query_as("SELECT j.id,j.cost,CASE WHEN j.status IN ('completed','skipped') THEN 'completed' ELSE 'error' END,
         j.output->'_cost_accounting' FROM lab_judgment_results j JOIN lab_judgment_campaigns c ON j.campaign_id=c.id
         WHERE c.run_id=$1 AND c.deleted_at IS NULL AND j.deleted_at IS NULL").bind(id).fetch_all(&mut *db).await?;
    let judge = correlated(db, &format!("lab://run/{id}/judge/"), judgments).await?;
    let reason = if successes == 0 {
        Some("no_success")
    } else if run["total_cases"] != count
        || !matches!(
            run["status"].as_str(),
            Some("completed" | "partial" | "failed" | "cancelled")
        )
    {
        Some("incomplete_execution")
    } else if unverified > 0 {
        Some("incomplete_verification")
    } else if candidate["total_cost"].is_null() {
        Some("incomplete_costs")
    } else {
        None
    };
    let per_success = candidate["total_cost"]
        .as_f64()
        .filter(|_| reason.is_none())
        .map(|cost| cost / successes as f64);
    Ok(
        json!({"scope":"isolated_mechanism","observations":count,"expected_observations":run["total_cases"],
        "benchmark_successes":successes,"failed_candidates":failed,"unverified":unverified,"candidate":candidate,"judge":judge,
        "cost_per_success":per_success,"unavailable_reason":reason}),
    )
}
