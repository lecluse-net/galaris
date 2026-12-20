//! A reviewer sees the judge only after their own immutable submission.
use super::{access, create::invalid, runs};
use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json, Router,
    extract::{Path, Query, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::get,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use sqlx::{FromRow, PgConnection};
use std::collections::BTreeMap;
use uuid::Uuid;

mod calibration;

pub(super) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/evaluation/{mechanism}/runs/{id}/human-review",
        get(list).post(submit),
    )
}

#[derive(Deserialize)]
struct Filter {
    campaign_id: Option<Uuid>,
}

struct Campaign {
    id: Uuid,
    configuration: Value,
}
#[derive(Serialize, FromRow)]
struct Item {
    result_id: Uuid,
    name: String,
    repetition: i32,
    input: Value,
    reference: Option<Value>,
    output: Value,
    assessment: Option<Value>,
    human_score: Option<f64>,
    human_verdict: Option<String>,
    judge: Option<Value>,
}

#[derive(Serialize)]
struct Queue {
    campaign_id: Uuid,
    rubric: Value,
    parameters: Value,
    items: Vec<Item>,
    calibration: Value,
}

#[derive(Deserialize, Serialize)]
struct Dimension {
    code: String,
    score_percent: f64,
    assessment: String,
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Submission {
    #[serde(skip_serializing)]
    campaign_id: Uuid,
    #[serde(skip_serializing)]
    result_id: Uuid,
    dimensions: Vec<Dimension>,
    #[serde(default)]
    critical_failures: Vec<String>,
    explanation: String,
}

fn score(
    input: &Submission,
    config: &Value,
    details: &Value,
    headers: &HeaderMap,
) -> Result<(f64, &'static str), ApiError> {
    let dimensions = || {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            localized(
                headers,
                [
                    "Score every rubric dimension exactly once",
                    "Notez chaque critère de la rubrique exactement une fois",
                    "每项标准须且只能评分一次",
                ],
            ),
        )
    };
    let rubric = &config["rubric"];
    let criteria = rubric["dimensions"]
        .as_array()
        .ok_or_else(ApiError::internal)?;
    let mut scores = BTreeMap::new();
    if !(1..=20).contains(&input.dimensions.len())
        || input.critical_failures.len() > 8
        || !(1..=4000).contains(&input.explanation.chars().count())
    {
        return Err(invalid());
    }
    for item in &input.dimensions {
        if !(2..=80).contains(&item.code.len())
            || !item.code.as_bytes()[0].is_ascii_lowercase()
            || !item
                .code
                .bytes()
                .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
            || !(0.0..=100.0).contains(&item.score_percent)
            || !(1..=1500).contains(&item.assessment.chars().count())
        {
            return Err(invalid());
        }
        if scores
            .insert(item.code.as_str(), item.score_percent)
            .is_some()
        {
            return Err(dimensions());
        }
    }
    let mut total = 0.;
    let mut weight_sum = 0.;
    for criterion in criteria {
        let code = criterion["code"].as_str().ok_or_else(ApiError::internal)?;
        let weight = criterion["weight_percent"]
            .as_f64()
            .ok_or_else(ApiError::internal)?;
        total += scores.remove(code).ok_or_else(dimensions)? * weight / 100.;
        weight_sum += weight;
    }
    if weight_sum != 100. {
        return Err(ApiError::internal());
    }
    if !scores.is_empty() {
        return Err(dimensions());
    }
    if !input.critical_failures.is_empty() {
        total = total.min(
            rubric["critical_failure_cap_percent"]
                .as_f64()
                .ok_or_else(ApiError::internal)?,
        );
    }
    let critical = details["checks"].as_array().is_some_and(|checks| {
        checks
            .iter()
            .any(|c| c["passed"] != true && c["critical"] == true)
    });
    let failed = critical
        || !input.critical_failures.is_empty()
        || total < config["pass_threshold"].as_f64().unwrap_or(75.);
    Ok((total, if failed { "fail" } else { "pass" }))
}

async fn campaign(
    db: &mut PgConnection,
    headers: &HeaderMap,
    mechanism: &str,
    id: Uuid,
    selected: Option<Uuid>,
    lock: bool,
) -> Result<(Value, Campaign), ApiError> {
    // A read-only queue uses the HTTP snapshot. A submission pins the run,
    // dataset and immutable rubric before locking the exact candidate.
    let (parent, judgment) = if lock {
        (" FOR SHARE OF r,d", " FOR SHARE")
    } else {
        ("", "")
    };
    let (parameters, campaign, config) = sqlx::query_as::<_, (Value, Option<Uuid>, Option<Value>)>(
        &format!(
            "WITH benchmark AS MATERIALIZED (
                 SELECT r.id,coalesce(r.configuration_snapshot->'parameters','{{}}'::jsonb) AS parameters
                 FROM lab_evaluation_runs r JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
                 WHERE r.id=$1 AND d.mechanism=$2 AND r.deleted_at IS NULL AND d.deleted_at IS NULL{parent}
             )
             SELECT r.parameters,j.id,j.configuration FROM benchmark r
             LEFT JOIN LATERAL (
                 SELECT id,configuration FROM lab_judgment_campaigns
                 WHERE run_id=r.id AND deleted_at IS NULL AND ($3::uuid IS NULL OR id=$3)
                 ORDER BY sequence DESC LIMIT 1{judgment}
             ) j ON true"
        )
    )
    .bind(id)
    .bind(mechanism)
    .bind(selected)
    .fetch_optional(db)
    .await?
    .ok_or_else(|| runs::missing(headers))?;
    let id = campaign.ok_or_else(|| {
        ApiError::new(
            StatusCode::NOT_FOUND,
            localized(
                headers,
                [
                    "No judgment campaign available",
                    "Aucune campagne de jugement disponible",
                    "暂无评判活动",
                ],
            ),
        )
    })?;
    let configuration = config.ok_or_else(ApiError::internal)?;
    Ok((parameters, Campaign { id, configuration }))
}

impl Campaign {
    async fn record(
        &self,
        db: &mut PgConnection,
        headers: &HeaderMap,
        reviewer: i32,
        run: Uuid,
        input: &Submission,
    ) -> Result<(), ApiError> {
        let details: Value = sqlx::query_scalar(
            "SELECT c.score_details FROM lab_evaluation_run_cases c
             WHERE c.run_id=$1 AND c.id=$2 AND c.error IS NULL AND c.actual_output IS NOT NULL
               AND c.deleted_at IS NULL
             FOR UPDATE OF c")
            .bind(run)
            .bind(input.result_id)
            .fetch_optional(&mut *db)
            .await?
            .ok_or_else(||ApiError::new(StatusCode::NOT_FOUND,localized(headers,[
                "Candidate output not available","La sortie candidate n’est pas disponible","候选输出不可用"
            ])))?;
        let (score, verdict) = score(input, &self.configuration, &details, headers)?;
        let saved = sqlx::query(
            "INSERT INTO lab_human_reviews(id,campaign_id,result_id,reviewer_id,assessment,score_percent,verdict,created_by)
             VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$3)
             ON CONFLICT(campaign_id,result_id,reviewer_id) DO NOTHING")
            .bind(self.id).bind(input.result_id).bind(reviewer).bind(json!(input))
            .bind(score).bind(verdict).execute(db).await?;
        if saved.rows_affected() == 0 {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                localized(
                    headers,
                    [
                        "This review is already submitted and cannot be changed after disclosure",
                        "Cette revue est déjà enregistrée et ne peut plus être modifiée après révélation",
                        "此评审已提交，公开后不可修改",
                    ],
                ),
            ));
        }
        Ok(())
    }
}

async fn items(
    db: &mut PgConnection,
    run: Uuid,
    campaign: Uuid,
    reviewer: i32,
) -> Result<Vec<Item>, ApiError> {
    Ok(sqlx::query_as(
        "SELECT r.id AS result_id,coalesce(r.case_snapshot->>'name','') AS name,r.repetition,
            r.case_snapshot->'input_data' AS input,r.case_snapshot->'expected_output' AS reference,
            r.actual_output AS output,h.assessment,h.score_percent AS human_score,h.verdict AS human_verdict,
            CASE WHEN j.id IS NOT NULL THEN jsonb_build_object(
                'id',j.id,'result_id',j.result_id,'status',j.status,'verdict',j.verdict,'output',j.output,
                'score_percent',j.score_percent,'cost',j.cost,'duration',j.duration,'error',j.error) END AS judge
         FROM lab_evaluation_run_cases r
         LEFT JOIN lab_human_reviews h ON h.result_id=r.id AND h.campaign_id=$2 AND h.reviewer_id=$3 AND h.deleted_at IS NULL
         LEFT JOIN lab_judgment_results j ON j.result_id=h.result_id AND j.campaign_id=h.campaign_id AND j.deleted_at IS NULL
         WHERE r.run_id=$1 AND r.deleted_at IS NULL AND r.error IS NULL AND r.actual_output IS NOT NULL
         ORDER BY r.created_at")
        .bind(run).bind(campaign).bind(reviewer).fetch_all(db).await?)
}

async fn queue(
    campaign: Campaign,
    parameters: Value,
    items: Vec<Item>,
) -> Result<Json<Queue>, ApiError> {
    let rubric = campaign
        .configuration
        .get("rubric")
        .cloned()
        .ok_or_else(ApiError::internal)?;
    // CPU-bound resampling happens after releasing the DB connection.
    tokio::task::spawn_blocking(move || {
        let calibration = calibration::compute(&items);
        Json(Queue {
            campaign_id: campaign.id,
            rubric,
            parameters,
            items,
            calibration,
        })
    })
    .await
    .map_err(|_| ApiError::internal())
}

async fn list(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
    Query(filter): Query<Filter>,
) -> Result<Json<Queue>, ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, false).await?;
    let (params, campaign) =
        campaign(&mut tx, &headers, &mechanism, id, filter.campaign_id, false).await?;
    let items = items(&mut tx, id, campaign.id, actor.user.id).await?;
    tx.commit().await?;
    queue(campaign, params, items).await
}

async fn submit(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path((mechanism, id)): Path<(String, Uuid)>,
    body: Result<Json<Submission>, JsonRejection>,
) -> Result<Json<Queue>, ApiError> {
    let Json(input) = body.map_err(|_| invalid())?;
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let (params, campaign) =
        campaign(&mut tx, &headers, &mechanism, id, Some(input.campaign_id), true).await?;
    campaign.record(&mut tx, &headers, actor.user.id, id, &input).await?;
    let items = items(&mut tx, id, campaign.id, actor.user.id).await?;
    tx.commit().await?;
    queue(campaign, params, items).await
}

/// Check the frozen rubric again after approval. Only an agent assessment
/// can be inserted here, regardless of who approved the command.
pub(super) async fn agent_assessment(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    agent: i32,
    key: &str,
    data: &Value,
    submission: Option<Option<Uuid>>,
) -> Result<Value, crate::app::harness::contracts::InferenceError> {
    use crate::app::harness::contracts::InferenceError;
    use sha2::{Digest, Sha256};
    let invalid = InferenceError::InvalidRequest("Invalid Lab assessment.");
    let input: Submission = serde_json::from_value(data.clone()).map_err(|_| invalid)?;
    let row:Option<(Value,Value,String)>=sqlx::query_as(
        "SELECT j.configuration,c.score_details,encode(sha256(convert_to(c.actual_output::text,'UTF8')),'hex')
         FROM lab_evaluation_run_cases c JOIN lab_evaluation_runs r ON r.id=c.run_id
         JOIN lab_evaluation_datasets d ON d.id=r.dataset_id JOIN lab_judgment_campaigns j ON j.run_id=r.id
         WHERE d.mechanism=$1 AND c.id=$2 AND j.id=$3 AND c.error IS NULL AND c.actual_output IS NOT NULL
           AND c.deleted_at IS NULL AND r.deleted_at IS NULL AND d.deleted_at IS NULL AND j.deleted_at IS NULL
           AND NOT EXISTS (SELECT FROM lab_agent_reviews a WHERE a.agent_id=$4 AND a.result_id=c.id AND a.campaign_id=j.id)
         FOR SHARE OF d,r,j FOR UPDATE OF c")
        .bind(key).bind(input.result_id).bind(input.campaign_id).bind(agent).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    let Some((config, details, output)) = row else {
        return if submission.is_some() {
            Err(invalid)
        } else {
            Ok(json!({"eligible":false}))
        };
    };
    let (total, verdict) =
        score(&input, &config, &details, &HeaderMap::new()).map_err(|_| invalid)?;
    let Some(work) = submission else {
        return Ok(
            json!({"eligible":true,"output":output,"rubric":hex::encode(Sha256::digest(json!([config,details]).to_string()))}),
        );
    };
    let id:Uuid=sqlx::query_scalar("INSERT INTO lab_agent_reviews(id,agent_id,work_id,result_id,campaign_id,assessment,score_percent,verdict)
        VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7) ON CONFLICT(agent_id,campaign_id,result_id) DO NOTHING RETURNING id")
        .bind(agent).bind(work).bind(input.result_id).bind(input.campaign_id).bind(json!(input))
        .bind(total).bind(verdict).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?.ok_or(invalid)?;
    Ok(
        json!({"id":id,"author_kind":"agent","agent_id":agent,"work_uri":work.map(|id|format!("galaris://work/{id}")),
        "result_id":input.result_id,"campaign_id":input.campaign_id,"assessment":input,"score_percent":total,"verdict":verdict}),
    )
}
