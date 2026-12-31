//! Pair on immutable inputs, references and repetition. Never use a mutable case ID.
use super::{INVALID, Page, Run};
use crate::app::inference::contracts::InferenceError;
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};
use axum::{
    Json,
    extract::{Path, Query, State, rejection::QueryRejection},
    http::{HeaderMap, StatusCode},
};
use serde::Deserialize;
use serde_json::{Map, Value, json};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    mechanism: String,
    left_run_id: Uuid,
    right_run_id: Uuid,
    axis: String,
    pagination: Value,
    focus: Option<String>,
    dimension: Option<String>,
}

#[derive(Deserialize)]
pub(in crate::app::lab) struct Filters {
    left_run_id: Uuid,
    right_run_id: Uuid,
    axis: Option<String>,
    focus: Option<String>,
    dimension: Option<String>,
    offset: Option<i64>,
    limit: Option<i64>,
}

pub(in crate::app::lab) async fn http(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(mechanism): Path<String>,
    query: Result<Query<Filters>, QueryRejection>,
) -> Result<Json<Value>, ApiError> {
    let mut tx = super::super::access(&state, &actor, &headers, &mechanism, false).await?;
    let invalid = || ApiError::new(StatusCode::UNPROCESSABLE_ENTITY, "Invalid comparison filters");
    let Query(filters) = query.map_err(|_| invalid())?;
    let page = Page {
        offset: filters.offset.unwrap_or(0),
        limit: filters.limit.unwrap_or(50),
        ..Page::default()
    };
    if page.limit < 1
        || page.offset < 0
        || page.offset > i64::MAX - page.limit
        || filters.dimension.as_deref().is_some_and(|code| {
            !(2..=80).contains(&code.len()) || !code.as_bytes()[0].is_ascii_lowercase()
                || !code.bytes().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == b'_')
        })
    {
        return Err(invalid());
    }
    if filters.focus.as_deref() == Some("dimension") && filters.dimension.is_none() {
        return Err(ApiError::new(StatusCode::UNPROCESSABLE_ENTITY,
            "A dimension code is required for the dimension filter."));
    }
    let mut report = report(&mut tx, &mechanism, filters, page, true)
        .await
        .map_err(|error| match error {
            InferenceError::InvalidRequest(_) => invalid(),
            _ => ApiError::internal(),
        })?
        .ok_or_else(|| ApiError::new(StatusCode::NOT_FOUND, "Lab run not found."))?;
    tx.commit().await?;
    if let Some(fields) = report.as_object_mut() {
        fields.remove("note");
    }
    Ok(Json(report))
}

fn normalize(config: &mut Value, axis: &str) {
    if let Some(fields) = config.as_object_mut() {
        match axis {
            "parameters" => {
                fields.remove("parameters");
            }
            "prompt" => {
                fields.remove("prompt_suffix");
                fields.remove("system_prompt");
                for name in [
                    "planner_configuration",
                    "topic_configuration",
                    "memory_extraction_configuration",
                ] {
                    if let Some(nested) = fields.get_mut(name).and_then(Value::as_object_mut) {
                        nested.remove("system_prompt");
                    }
                }
            }
            _ => {
                for key in [
                    "dataset_id",
                    "dataset_revision",
                    "dataset_name",
                    "fingerprints",
                    "resolved_at",
                    "prompt_dataset_id",
                    "prompt_dataset_name",
                    "prompt_dataset_revision",
                    "prompt_source",
                    "prompt_suffix_sha256",
                    "conversation_action_policy_sha256",
                ] {
                    fields.remove(key);
                }
            }
        }
    }
}
fn differences(
    mut configs: [Value; 2],
    judges: [Option<Value>; 2],
    axis: &str,
) -> Vec<&'static str> {
    let mut changes = vec![];
    for key in ["corpus", "candidate"] {
        let fp = &configs[0]["fingerprints"][key];
        if fp.is_null() || fp == "" || fp != &configs[1]["fingerprints"][key] {
            changes.push(key);
        }
    }
    if judges[0].as_ref().is_none_or(Value::is_null) || judges[0] != judges[1] {
        changes.push("judge");
    }
    for c in &mut configs {
        normalize(c, "context");
    }
    if configs[0] != configs[1] {
        changes.push("context");
    }
    if axis != "model" {
        for c in &mut configs {
            normalize(c, axis);
        }
        if configs[0] != configs[1] {
            changes.push("other_configuration");
        }
    }
    changes
}

pub(in crate::app::lab) async fn compare(
    tx: &mut Transaction<'_, Postgres>,
    args: &Map<String, Value>,
) -> Result<Value, InferenceError> {
    let Request {
        mechanism,
        left_run_id: left,
        right_run_id: right,
        axis,
        pagination,
        focus,
        dimension,
    } = serde_json::from_value(Value::Object(args.clone())).map_err(|_| INVALID)?;
    let page = Page::parse(&pagination)?;
    let filters = Filters {
        left_run_id: left, right_run_id: right, axis: Some(axis), focus, dimension,
        offset: None, limit: None,
    };
    report(tx, &mechanism, filters, page, false).await?.ok_or(INVALID)
}

async fn report(
    tx: &mut Transaction<'_, Postgres>,
    mechanism: &str,
    filters: Filters,
    page: Page,
    include_outputs: bool,
) -> Result<Option<Value>, InferenceError> {
    let Filters { left_run_id: left, right_run_id: right, axis, focus, dimension, .. } = filters;
    let axis = axis.unwrap_or_else(|| "model".to_owned());
    let focus = focus.as_deref().unwrap_or("all");
    if !matches!(axis.as_str(), "model" | "prompt" | "parameters")
        || !matches!(focus, "all" | "critical" | "verdict" | "dimension")
        || focus == "dimension" && dimension.as_deref().is_none_or(str::is_empty)
    {
        return Err(INVALID);
    }
    let storage = |_: sqlx::Error| InferenceError::Storage;
    // HTTP uses a read-only repeatable snapshot. MCP locks both parent
    // paths in ID order, then reads the latest campaigns in a fresh
    // statement so a concurrent rejudgment cannot hide behind an old snapshot.
    let ids = [left, right];
    let lock = if include_outputs { "" } else { " FOR SHARE OF r,d" };
    let sql = format!(
        "SELECT {} {} AND d.deleted_at IS NULL AND r.id=ANY($2) ORDER BY r.id{lock}",
        include_str!("../run_columns.sql"),
        include_str!("../runs.sql"),
    );
    let mut saved = sqlx::query_as::<_, Run>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(mechanism)
        .bind(ids.as_slice())
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?;
    if saved.len() != 1 + usize::from(left != right) {
        return Ok(None);
    }
    if left > right {
        saved.reverse();
    }
    let mut saved = saved.into_iter().map(|run| json!(run));
    let before = saved.next().ok_or(INVALID)?;
    let after = saved.next().unwrap_or_else(|| before.clone());
    let runs = [before, after];
    let lock = if include_outputs { "" } else { " FOR SHARE" };
    let sql = format!(
        "SELECT (SELECT configuration FROM lab_judgment_campaigns
                 WHERE run_id=q.id AND deleted_at IS NULL ORDER BY sequence DESC LIMIT 1{lock})
         FROM unnest($1::uuid[]) WITH ORDINALITY AS q(id,pos) ORDER BY q.pos",
    );
    let judges: [Option<Value>; 2] = sqlx::query_scalar::<_, Option<Value>>(sqlx::AssertSqlSafe(sql.as_str()))
        .bind(ids.as_slice())
        .fetch_all(&mut **tx)
        .await
        .map_err(storage)?
        .try_into()
        .map_err(|_| InferenceError::Storage)?;
    let changes = differences(
        runs.each_ref().map(|r| r["configuration_snapshot"].clone()),
        judges,
        &axis,
    );
    let allowed = if axis == "model" {
        "candidate"
    } else {
        "context"
    };
    let mut blockers = changes
        .iter()
        .copied()
        .filter(|k| *k != allowed)
        .collect::<Vec<_>>();
    let mut report: Value = sqlx::query_scalar(include_str!("comparison.sql"))
        .bind(left)
        .bind(right)
        .bind(blockers.is_empty())
        .bind(focus)
        .bind(dimension)
        .bind(page.limit)
        .bind(page.offset)
        .bind(include_outputs)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)?;
    if report["summary"]["ambiguous"] != 0 {
        blockers.push("ambiguous_case_pairing");
    }
    report["axis"] = json!(axis);
    report["differences"] = json!(changes);
    report["blockers"] = json!(blockers);
    report["comparable"] = json!(blockers.is_empty());
    let samples = report
        .as_object_mut()
        .and_then(|r| r.remove("samples"))
        .unwrap_or_default();
    report["quality_uncertainty"] = if blockers.is_empty() {
        tokio::task::spawn_blocking(move || super::estimate::bootstrap(samples))
            .await
            .map_err(|_| InferenceError::Storage)?
    } else {
        Value::Null
    };
    report["economics"] = super::economics::comparison(tx, ids, &runs).await.map_err(storage)?;
    let [a, b] = runs;
    report["left"] = a;
    report["right"] = b;
    report["note"] = json!(
        "Descriptive observed results; missing judgments are not successes. Repeat with reversed runs to inspect unmatched cases."
    );
    Ok(Some(report))
}
