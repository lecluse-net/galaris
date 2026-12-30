//! Freeze a Lab benchmark in the same transaction as the scheduler
//! notification. The worker owns inference and later publication.
use super::{Admission, Run, missing_dataset, rejudge};
use crate::core::{
    http::{ApiError, AppState, localized},
    user::Actor,
};
use axum::{
    Json,
    extract::{
        Path, State,
        rejection::{JsonRejection, PathRejection},
    },
    http::{HeaderMap, StatusCode},
};
use serde_json::Value;
use uuid::Uuid;

pub(in crate::app::lab) mod cases;
pub(in crate::app::lab) mod configuration;
mod fingerprints;
#[cfg(test)]
#[path = "../../tests/datasets/runs/start/mod.rs"]
mod tests;

struct Start {
    llm_id: i32,
    judge_llm_id: Option<i32>,
    repetitions: i32,
    max_cost: Option<f64>,
}

// EvaluationRunStart accepts integer-valued JSON numbers and form strings.
pub(super) fn integer(value: &Value, field: &'static str) -> Result<i32, ApiError> {
    let parsed = match value {
        Value::Bool(v) => Some(i32::from(u8::from(*v))),
        Value::Number(v) => v
            .as_f64()
            .filter(|n| n.fract() == 0. && (i32::MIN as f64..=i32::MAX as f64).contains(n))
            .map(|n| n as i32),
        Value::String(v) => {
            let v = v.trim();
            let digits = v
                .split_once('.')
                .filter(|(_, part)| !part.is_empty() && part.bytes().all(|b| b == b'0'))
                .map_or(v, |(whole, _)| whole);
            digits.parse().ok()
        }
        _ => None,
    };
    parsed.ok_or_else(|| {
        ApiError::body_validation(field, "int_parsing", "Input should be a valid integer")
    })
}

impl Start {
    fn parse(body: &Value) -> Result<Self, ApiError> {
        let fields = body.as_object().ok_or_else(|| {
            ApiError::invalid_body("model_attributes_type", "Expected a benchmark request")
        })?;
        let llm_id = integer(
            fields
                .get("llm_id")
                .ok_or_else(|| ApiError::body_validation("llm_id", "missing", "Field required"))?,
            "llm_id",
        )?;
        let judge_llm_id = fields
            .get("judge_llm_id")
            .filter(|v| !v.is_null())
            .map(|v| integer(v, "judge_llm_id"))
            .transpose()?;
        let repetitions = fields
            .get("repetitions")
            .map(|v| integer(v, "repetitions"))
            .transpose()?
            .unwrap_or(1);
        if !(1..=20).contains(&repetitions) {
            return Err(ApiError::body_validation(
                "repetitions",
                "range",
                "Repetitions must be between 1 and 20",
            ));
        }
        let max_cost = match fields.get("max_cost") {
            None | Some(Value::Null) => None,
            Some(value) => {
                let amount = match value {
                    Value::String(v) => v.trim().parse::<f64>().ok(),
                    Value::Bool(v) => Some(f64::from(u8::from(*v))),
                    _ => value.as_f64(),
                };
                Some(amount.filter(|v| v.is_finite() && *v > 0.).ok_or_else(|| {
                    ApiError::body_validation(
                        "max_cost",
                        "greater_than",
                        "Budget must be positive and finite",
                    )
                })?)
            }
        };
        Ok(Self {
            llm_id,
            judge_llm_id,
            repetitions,
            max_cost,
        })
    }
}

pub(super) async fn start(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    path: Result<Path<(String, Uuid)>, PathRejection>,
    body: Result<Json<Value>, JsonRejection>,
) -> Result<(StatusCode, Json<Run>), ApiError> {
    let Path((mechanism, id)) = path.map_err(|_| {
        ApiError::new(
            StatusCode::UNPROCESSABLE_ENTITY,
            "Invalid evaluation dataset",
        )
    })?;
    let admission = Admission::begin(&state, &actor, &headers, &mechanism).await?;
    let Json(body) =
        body.map_err(|_| ApiError::invalid_body("json_invalid", "Expected a benchmark request"))?;
    let request = Start::parse(&body)?;
    let run = admission.start(id, request).await?;
    Ok((StatusCode::ACCEPTED, Json(run)))
}

impl Admission<'_> {
    async fn start(mut self, id: Uuid, request: Start) -> Result<Run, ApiError> {
        let tx = &mut self.tx;
        let mechanism = self.mechanism;
        let headers = self.headers;
        let dataset: Value = sqlx::query_scalar(concat!(
            "SELECT ", include_str!("../benchmark_inputs.sql"),
            " FROM lab_evaluation_datasets d
              WHERE d.id=$1 AND d.mechanism=$2 AND d.deleted_at IS NULL FOR SHARE"
        ))
        .bind(id)
        .bind(mechanism)
        .fetch_optional(&mut **tx)
        .await?
        .ok_or_else(|| missing_dataset(headers))?;
        let invalid_model = || {
            ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                localized(
                    headers,
                    [
                        "The selected test LLM is unavailable or does not support chat",
                        "Le LLM de test sélectionné est indisponible ou ne prend pas en charge le chat",
                        "所选测试模型不可用或不支持聊天",
                    ],
                ),
            )
        };
        let (candidate, decision) = rejudge::model(tx, request.llm_id, mechanism)
            .await?
            .ok_or_else(invalid_model)?;
        // Decision-capable models classify the input first. The worker
        // generates new topics and memories with the frozen DREAM chat binding.
        let generation = if decision
            && matches!(
                mechanism,
                "topic_classification" | "memory_extraction"
            ) {
            let id = configuration::generation_model(tx)
                .await?
                .ok_or_else(invalid_model)?;
            Some(
                rejudge::chat(tx, id)
                    .await?
                    .ok_or_else(invalid_model)?,
            )
        } else {
            None
        };
        let (judge_id, judge, effort) = rejudge::judge(
            tx,
            request.judge_llm_id,
            Some((headers, mechanism)),
        )
        .await?;
        let mut configuration = configuration::snapshot(tx, mechanism, &dataset).await?;
        if let Some(model) = generation {
            configuration["generation_llm_snapshot"] = model;
        }
        configuration["judge_reasoning_effort"] = effort;
        let snapshots = cases::snapshots(
            tx,
            mechanism,
            id,
            &dataset["parameters"],
            &configuration,
            request.repetitions,
        )
        .await?;
        if snapshots.is_empty() {
            return Err(ApiError::new(
                StatusCode::UNPROCESSABLE_ENTITY,
                localized(
                    headers,
                    [
                        "This dataset has no enabled, ready case",
                        "Ce jeu ne contient aucun cas actif et prêt",
                        "此数据集没有已启用且就绪的用例",
                    ],
                ),
            ));
        }
        configuration["fingerprints"] =
            fingerprints::benchmark_fingerprints(&snapshots, &configuration, &candidate, &judge)
                .ok_or_else(|| {
                    ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid benchmark inputs")
                })?;
        let score_version = configuration::score_version(mechanism).ok_or_else(ApiError::internal)?;
        let total = i32::try_from(snapshots.len()).map_err(|_| ApiError::internal())?;

        // Each accepted POST is an independent experiment, even when its four
        // comparison fingerprints match a previous run.
        let run_id = Uuid::new_v4();
        let run = sqlx::query_as::<_, Run>(concat!(
            "INSERT INTO lab_evaluation_runs AS r(id,dataset_id,llm_id,judge_llm_id,status,score_version,
                 repetitions,max_cost,llm_snapshot,judge_llm_snapshot,configuration_snapshot,
                 case_snapshots,total_cases,created_by,updated_by)
             VALUES($1,$2,$3,$4,'queued',$5,$6,$7,$8,$9,$10,$11,$12,$13,$13) RETURNING ",
            include_str!("../run_columns.sql")
        ))
        .bind(run_id)
        .bind(id)
        .bind(request.llm_id)
        .bind(judge_id)
        .bind(score_version)
        .bind(request.repetitions)
        .bind(request.max_cost)
        .bind(candidate)
        .bind(judge)
        .bind(configuration)
        .bind(Value::Array(snapshots))
        .bind(total)
        .bind(self.user)
        .fetch_one(&mut **tx)
        .await?;
        self.queue(run).await
    }
}
