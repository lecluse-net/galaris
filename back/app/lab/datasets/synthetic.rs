//! Generate reviewable drafts with the frozen settings of an experiment.
//! Only shared parameters and source metadata leave the database. Existing
//! examples and their answers never enter the generation prompt.
use super::{
    Dataset, access, case_edit, configuration,
    create::{self, invalid},
    edit, missing_dataset,
    preview::executor,
    runs,
};
use crate::{
    app::lab::{mcp::operation::spaced_json, operations::Execution, worker},
    core::{
        http::{ApiError, AppState, localized},
        user::Actor,
    },
};
use axum::{
    Json, Router,
    extract::{Path, State, rejection::JsonRejection},
    http::{HeaderMap, StatusCode},
    routing::post,
};
use serde::{Deserialize, Serialize};
use serde_json::{Value, json};
use std::time::Duration;
use uuid::Uuid;

mod content;
mod contract;
#[cfg(test)]
mod tests;

pub(in crate::app::lab) fn routes() -> Router<AppState> {
    Router::new().route(
        "/api/evaluation/{mechanism}/datasets/synthetic",
        post(generate),
    )
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct Request {
    name: String,
    #[serde(default)]
    instructions: String,
    #[serde(default = "count")]
    count: i32,
    #[serde(default = "language")]
    language: String,
    llm_id: Option<i32>,
    source_dataset_id: Option<Uuid>,
    source_revision: Option<i32>,
    #[serde(default = "categories")]
    categories: Vec<String>,
}

fn count() -> i32 {
    8
}
fn language() -> String {
    "fr".into()
}
fn categories() -> Vec<String> {
    vec!["nominal".into(), "ambiguity".into(), "incomplete".into()]
}

impl Request {
    fn normalize(&mut self) -> Result<(), ApiError> {
        self.name = self.name.trim().to_owned();
        self.instructions = self.instructions.trim().to_owned();
        if !create::valid_name(&self.name, 300)
            || self.instructions.contains('\0')
            || self.instructions.chars().count() > 6000
            || !(1..=20).contains(&self.count)
            || !matches!(self.language.as_str(), "fr" | "en" | "zh")
            || self.llm_id.is_some_and(|id| id <= 0)
            || self.source_revision.is_some_and(|rev| rev <= 0)
            || self.source_dataset_id.is_some() != self.source_revision.is_some()
            || !(1..=8).contains(&self.categories.len())
            || self.categories.iter().any(|cat| {
                !matches!(
                    cat.as_str(),
                    "nominal"
                        | "ambiguity"
                        | "incomplete"
                        | "multilingual"
                        | "robustness"
                        | "security"
                        | "incident"
                        | "alternative"
                )
            })
        {
            return Err(invalid());
        }
        let mut seen = std::collections::HashSet::new();
        self.categories.retain(|cat| seen.insert(cat.clone()));
        if self.categories.len() > self.count as usize {
            return Err(invalid());
        }
        Ok(())
    }
}

fn duplicate(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "A dataset with this name already exists in this lab; choose another name",
                "Un jeu de ce nom existe déjà dans ce laboratoire ; choisissez un autre nom",
                "此实验室中已有同名数据集，请选择其他名称",
            ],
        ),
    )
}

fn timeout(headers: &HeaderMap) -> ApiError {
    ApiError::new(
        StatusCode::UNPROCESSABLE_ENTITY,
        localized(
            headers,
            [
                "Generation exceeded three minutes; request fewer cases or choose another model",
                "La génération a dépassé trois minutes ; réduisez le nombre de cas ou choisissez un autre modèle",
                "生成时间超过三分钟，请减少用例数量或选择其他模型",
            ],
        ),
    )
}

struct Generation {
    model: Value,
    config: Value,
    suffix: Option<String>,
    source: Option<Value>,
    fixed: Option<Value>,
    prompt: String,
}

async fn prepare(
    db: &mut sqlx::PgConnection,
    mechanism: &str,
    request: &Request,
    headers: &HeaderMap,
    frozen_model: Option<&Value>,
) -> Result<Generation, ApiError> {
    let exists:bool=sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM lab_evaluation_datasets WHERE mechanism=$1 AND name=$2 AND deleted_at IS NULL)"
    ).bind(mechanism).bind(&request.name).fetch_one(&mut *db).await?;
    if exists {
        return Err(duplicate(headers));
    }
    let model = match frozen_model {
        Some(model) => model.clone(),
        None => runs::generation_model(db, request.llm_id, headers).await?,
    };
    let mut source = None;
    let mut fixed = None;
    let (config, mut suffix) = if let Some(id) = request.source_dataset_id {
        let row:Dataset=sqlx::query_as(
            "SELECT *,0::bigint AS case_count,0::bigint AS ready_case_count
             FROM lab_evaluation_datasets WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL FOR SHARE"
        ).bind(id).bind(mechanism).fetch_optional(&mut *db).await?.ok_or_else(||missing_dataset(headers))?;
        if Some(row.revision) != request.source_revision {
            return Err(edit::revision_conflict(headers));
        }
        let mut config = row.configuration;
        configuration::resolve(db, mechanism, &mut config, &mut None).await?;
        fixed = Some(edit::parameters(mechanism, row.parameters)?);
        source = Some(
            json!({"dataset_id":id,"revision":row.revision,"name":row.name,"description":row.description}),
        );
        (config, row.prompt_suffix)
    } else if mechanism.ends_with("_executor") {
        // Resolve both live instructions and policy together below.
        (json!({}), None)
    } else {
        create::preview(db, mechanism, None).await?
    };

    let mut payload = contract::payload(mechanism).ok_or_else(invalid)?;
    payload["request"] = json!(request);
    payload["request"].as_object_mut().unwrap().remove("llm_id");
    payload["source_context"] = json!(source);
    payload["shared_parameters"] = json!(fixed);
    payload["parameter_policy"] = json!(if fixed.is_some() {
        "preserve_exactly"
    } else {
        "create_coherent_fictional_environment"
    });
    payload["algorithm"] = config.clone();
    payload["executor_instructions"] = json!(suffix);
    if let Some(kind) = mechanism.strip_suffix("_executor") {
        let (instructions, policy) = executor::settings(db, mechanism, suffix.clone()).await?;
        if suffix.is_none() {
            suffix = Some(instructions.clone());
            payload["executor_instructions"] = json!(suffix);
        }
        let parameters = fixed.as_ref().unwrap_or(edit::defaults(mechanism)?);
        let (_, system) =
            executor::render(kind, parameters, &instructions, &policy).map_err(|_| invalid())?;
        payload["executor_system_prompt"] = json!(system);
        payload["executor_prompt_context"] = json!(if fixed.is_some() {
            "selected_context_snapshot"
        } else {
            "example_with_default_parameters"
        });
        if let Some(tools) = fixed
            .as_ref()
            .and_then(|v| v["tool_catalog"].as_array())
            .filter(|v| !v.is_empty())
        {
            payload["simulated_tools"] = json!(tools);
        }
    }
    Ok(Generation {
        model,
        config,
        suffix,
        source,
        fixed,
        prompt: spaced_json(&payload, false),
    })
}

async fn generate(
    State(state): State<AppState>,
    actor: Actor,
    headers: HeaderMap,
    Path(mechanism): Path<String>,
    body: Result<Json<Request>, JsonRejection>,
) -> Result<(StatusCode, Json<Value>), ApiError> {
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let Json(mut request) = body.map_err(|_| invalid())?;
    request.normalize()?;
    let generation = prepare(&mut tx, &mechanism, &request, &headers, None).await?;
    tx.commit().await?;

    let canonical = json!(&request);
    let (drafts, cost) = tokio::time::timeout(
        Duration::from_secs(180),
        worker::generate(
            &state,
            &actor,
            &mechanism,
            &generation.model,
            request.source_dataset_id.zip(request.source_revision),
            contract::SYSTEM,
            &generation.prompt,
            contract::schema(),
            |output| content::validate(&mechanism, &canonical, output, generation.fixed.as_ref()),
        ),
    )
    .await
    .map_err(|_| timeout(&headers))??;

    // Model calls can outlive a role assignment or a source revision.
    let mut tx = access(&state, &actor, &headers, &mechanism, true).await?;
    let staged = Prepared {
        request,
        generation,
        drafts,
        cost,
    };
    let result = publish(&mut tx, &mechanism, actor.user.id, &headers, staged).await?;
    tx.commit().await?;
    Ok((StatusCode::CREATED, Json(result)))
}

/// Keep generated data private to this process until the operation owner
/// locks the lease and publishes the dataset and result in one transaction.
pub(in crate::app::lab) struct Prepared {
    request: Request,
    generation: Generation,
    drafts: Value,
    cost: f64,
}

fn frozen<'a>(input: &'a Value, model: &Value) -> Result<(&'a str, Request), ApiError> {
    let mechanism = input["mechanism"].as_str().ok_or_else(invalid)?;
    let mut request: Request =
        serde_json::from_value(input["request"].clone()).map_err(|_| invalid())?;
    request.normalize()?;
    let revisions = match request.source_dataset_id {
        Some(id) => json!({"dataset_id":id,"dataset_revision":request.source_revision}),
        None => json!({}),
    };
    if input["action"] != "lab_dataset_generate"
        || input["revisions"] != revisions
        || request.llm_id.is_none()
        || json!(request.llm_id) != input["llm_id"]
        || model["id"] != input["llm_id"]
    {
        return Err(invalid());
    }
    Ok((mechanism, request))
}

pub(in crate::app::lab) async fn operation(
    state: &AppState,
    op: &Execution,
) -> Result<Prepared, ApiError> {
    use worker::interactive::{Subject, structured_operation};
    let (mechanism, request) = frozen(&op.input, &op.model)?;
    let headers = HeaderMap::new();
    let mut tx = state.pool.begin().await?;
    let generation = prepare(&mut tx, mechanism, &request, &headers, Some(&op.model)).await?;
    tx.commit().await?;
    let canonical = json!(&request);
    let source = request.source_dataset_id.zip(request.source_revision);
    let (drafts, cost) = tokio::time::timeout(
        Duration::from_secs(180),
        structured_operation(
            state,
            op,
            mechanism,
            Subject::Synthetic { source },
            &op.input["reasoning_effort"],
            contract::SYSTEM,
            &generation.prompt,
            contract::schema(),
            |output| content::validate(mechanism, &canonical, output, generation.fixed.as_ref()),
        ),
    )
    .await
    .map_err(|_| timeout(&headers))??;
    Ok(Prepared {
        request,
        generation,
        drafts,
        cost,
    })
}

pub(in crate::app::lab) async fn publish_operation(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    op: &Execution,
    staged: Prepared,
) -> Result<Value, ApiError> {
    let mechanism = op.input["mechanism"].as_str().ok_or_else(invalid)?;
    publish(tx, mechanism, op.user, &HeaderMap::new(), staged).await
}

async fn publish(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    mechanism: &str,
    user: i32,
    headers: &HeaderMap,
    staged: Prepared,
) -> Result<Value, ApiError> {
    let Prepared {
        request,
        generation,
        drafts,
        cost,
    } = staged;
    let canonical = json!(&request);
    if let Some(id) = request.source_dataset_id {
        let revision:Option<i32>=sqlx::query_scalar(
            "SELECT revision FROM lab_evaluation_datasets WHERE id=$1 AND mechanism=$2 AND deleted_at IS NULL FOR SHARE"
        ).bind(id).bind(mechanism).fetch_optional(&mut **tx).await?;
        if revision.is_none() {
            return Err(missing_dataset(headers));
        }
        if revision != request.source_revision {
            return Err(edit::revision_conflict(headers));
        }
    }
    let cases = drafts["cases"]
        .as_array()
        .filter(|v| v.len() == request.count as usize)
        .ok_or_else(invalid)?;
    if mechanism == "planner" {
        let plans = cases.iter().map(|case| &case["expected_output"]).collect::<Vec<_>>();
        case_edit::check_plans(tx, mechanism, &plans).await?;
    }
    let dataset=sqlx::query_as::<_,Dataset>(
        "INSERT INTO lab_evaluation_datasets(id,mechanism,name,description,purpose,prompt_suffix,configuration,parameters,created_by)
         VALUES(gen_random_uuid(),$1,$2,$3,'work',$4,$5,$6,$7)
         ON CONFLICT (mechanism,name) WHERE deleted_at IS NULL DO NOTHING
         RETURNING *,$8::bigint AS case_count,0::bigint AS ready_case_count"
    ).bind(mechanism).bind(&request.name).bind(drafts["description"].as_str().ok_or_else(invalid)?)
        .bind(generation.suffix).bind(generation.config).bind(&drafts["parameters"]).bind(user)
        .bind(i64::from(request.count)).fetch_optional(&mut **tx).await?.ok_or_else(||duplicate(headers))?;
    let model = &generation.model;
    let provenance = json!({"source_kind":"synthetic","generator_version":"lab-synthetic/v2",
        "source_context":generation.source,"llm":{"id":model["id"],"code":model["code"],"model":model["model"]},
        "request":canonical,"generation_cost":cost});
    sqlx::query(
        "INSERT INTO lab_evaluation_cases(id,dataset_id,name,readiness,enabled,categories,input_data,
                                         expected_output,reference,source_capture,created_by)
         SELECT gen_random_uuid(),$1,item->>'name','draft',true,item->'categories',item->'input_data',
                item->'expected_output',$2::jsonb,
                $2::jsonb || jsonb_build_object('input_data',item->'native','output',item->'expected_output'),$3
         FROM jsonb_array_elements($4::jsonb) item"
    ).bind(dataset.id).bind(&provenance).bind(user).bind(&drafts["cases"]).execute(&mut **tx).await?;
    Ok(json!({"dataset":dataset,"cost":cost}))
}
