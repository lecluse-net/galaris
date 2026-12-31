//! Both sides use one set of reads. Stream checks and retain only accounting
//! receipts for reconciliation with the LLM ledger.
use crate::app::inference::cost::correlated_batch;
use futures_util::TryStreamExt;
use serde_json::{Value, json};
use sqlx::PgConnection;
use uuid::Uuid;

type Receipt = (Uuid, f64, String, Option<Value>);

#[derive(Default)]
struct Evidence {
    successes: usize,
    failed: usize,
    unverified: usize,
    candidates: Vec<Receipt>,
    judgments: Vec<Receipt>,
}

#[derive(sqlx::FromRow)]
struct Observation {
    run_id: Uuid,
    id: Uuid,
    cost: f64,
    error: bool,
    verdict: Option<String>,
    scored: bool,
    candidate_status: Option<String>,
    judge_status: Option<String>,
    checks: Option<Value>,
    rubric_version: Option<Value>,
    critical_failures: Option<Value>,
    accounting: Option<Value>,
}

impl Evidence {
    fn observe(&mut self, row: Observation) {
        let verdict = row.verdict.as_deref();
        if row.error || row.candidate_status.as_deref() == Some("failed") {
            self.failed += 1;
        } else if row.candidate_status.as_deref() == Some("completed")
            && row.judge_status.as_deref() == Some("completed")
            && row.rubric_version.as_ref().and_then(Value::as_str).is_some_and(|s| !s.is_empty())
            && row.scored
            && let Some(checks) = row.checks.as_ref().and_then(Value::as_array)
            && !checks.is_empty()
            && let Some(critical) = row.critical_failures.as_ref().and_then(Value::as_array)
            && matches!(verdict, Some("pass" | "fail"))
        {
            if verdict == Some("pass") {
                if critical.is_empty() && checks.iter().all(|c| c["passed"] == true) {
                    self.successes += 1;
                } else {
                    self.unverified += 1;
                }
            }
        } else {
            self.unverified += 1;
        }
        self.candidates.push((
            row.id,
            row.cost,
            if row.error { "error" } else { "completed" }.to_owned(),
            row.accounting,
        ));
    }

    fn report(&self, run: &Value, count: usize, candidate: Value, judge: Value) -> Value {
        let reason = if self.successes == 0 {
            Some("no_success")
        } else if run["total_cases"] != count
            || !matches!(
                run["status"].as_str(),
                Some("completed" | "partial" | "failed" | "cancelled")
            )
        {
            Some("incomplete_execution")
        } else if self.unverified > 0 {
            Some("incomplete_verification")
        } else if candidate["total_cost"].is_null() {
            Some("incomplete_costs")
        } else {
            None
        };
        let per_success = candidate["total_cost"]
            .as_f64()
            .filter(|_| reason.is_none())
            .map(|cost| cost / self.successes as f64);
        let mut result = json!({
            "scope":"isolated_mechanism","observations":count,"expected_observations":run["total_cases"],
            "benchmark_successes":self.successes,"failed_candidates":self.failed,"unverified":self.unverified,
            "cost_per_success":per_success,"unavailable_reason":reason,
        });
        result["candidate"] = candidate;
        result["judge"] = judge;
        result
    }
}

pub(super) async fn comparison(
    db: &mut PgConnection,
    ids: [Uuid; 2],
    runs: &[Value; 2],
) -> Result<Value, sqlx::Error> {
    let mut evidence = [Evidence::default(), Evidence::default()];
    let side = |run: Uuid| usize::from(run != ids[0]);
    let mut rows = sqlx::query_as::<_, Observation>(
        "SELECT run_id,id,cost,coalesce(error,'')<>'' AS error,verdict,score_percent IS NOT NULL AS scored,
             score_details->>'candidate_status' AS candidate_status,
             score_details->>'judge_status' AS judge_status,score_details->'checks' AS checks,
             judge_output->'rubric_version' AS rubric_version,
             judge_output->'critical_failures' AS critical_failures,
             score_details->'candidate_cost_accounting' AS accounting
         FROM lab_evaluation_run_cases WHERE run_id=ANY($1) AND deleted_at IS NULL",
    )
    .bind(ids.as_slice())
    .fetch(&mut *db);
    while let Some(row) = rows.try_next().await? {
        evidence[side(row.run_id)].observe(row);
    }
    drop(rows);
    let mut rows = sqlx::query_as::<_, (Uuid, Uuid, f64, String, Option<Value>)>(
        "SELECT c.run_id,j.id,j.cost,
                CASE WHEN j.status IN ('completed','skipped') THEN 'completed' ELSE 'error' END,
                j.output->'_cost_accounting'
         FROM lab_judgment_results j JOIN lab_judgment_campaigns c ON j.campaign_id=c.id
         WHERE c.run_id=ANY($1) AND c.deleted_at IS NULL AND j.deleted_at IS NULL",
    )
    .bind(ids.as_slice())
    .fetch(&mut *db);
    while let Some((run, id, cost, status, accounting)) = rows.try_next().await? {
        evidence[side(run)].judgments.push((id, cost, status, accounting));
    }
    drop(rows);
    let counts = evidence.each_ref().map(|side| side.candidates.len());
    let sides = 1 + usize::from(ids[0] != ids[1]);
    let mut groups = Vec::with_capacity(sides * 2);
    for (id, items) in ids.iter().zip(&mut evidence).take(sides) {
        groups.push((format!("lab://run/{id}/candidate/"), std::mem::take(&mut items.candidates)));
        groups.push((format!("lab://run/{id}/judge/"), std::mem::take(&mut items.judgments)));
    }
    let mut costs = correlated_batch(db, groups).await?.into_iter();
    let mut result = json!({});
    for (index, key) in ["left", "right"].into_iter().take(sides).enumerate() {
        let candidate = costs.next().ok_or(sqlx::Error::RowNotFound)?;
        let judge = costs.next().ok_or(sqlx::Error::RowNotFound)?;
        result[key] = evidence[index].report(&runs[index], counts[index], candidate, judge);
    }
    if sides == 1 {
        result["right"] = result["left"].clone();
    }
    Ok(result)
}
