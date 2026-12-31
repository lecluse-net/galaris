//! Dataset and case commands share the HTTP templates and read projections.
//! The actor is recorded on lab_commands. Never write a human creator for an agent.
use super::{configuration, create, edit, mcp, store};
use crate::app::{
    inference::contracts::InferenceError,
    services::native_capabilities::{LabChange as Op, LabRead},
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use uuid::Uuid;
type Tx<'a> = Transaction<'a, Postgres>;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Lab resource or revision.");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
fn id(v: &Value) -> Result<Uuid, InferenceError> {
    v.as_str().ok_or(INVALID)?.parse().map_err(|_| INVALID)
}
fn name(v: &Value, max: usize) -> Result<&str, InferenceError> {
    v.as_str()
        .filter(|s| create::valid_name(s, max))
        .map(str::trim)
        .ok_or(INVALID)
}
async fn defaults(tx: &mut Tx<'_>, key: &str, data: &Value) -> Result<Value, InferenceError> {
    let (config, suffix) =
        create::preview(tx, key, data["prompt_suffix"].as_str().map(str::to_owned))
            .await
            .map_err(|_| InferenceError::Storage)?;
    Ok(
        json!({"configuration":config,"suffix":suffix,"parameters":edit::defaults(key).map_err(|_|InferenceError::Storage)?}),
    )
}
pub(in crate::app::lab) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    op: Op,
    key: &str,
    args: &Value,
) -> Result<Value, InferenceError> {
    if matches!(op, Op::CancelRun | Op::DeleteRun) {
        let run = id(&args["run_id"])?;
        let status = super::runs::lock_state(tx, key, run)
            .await
            .map_err(storage)?
            .map(|(status, _)| status);
        let eligible = status.as_ref().is_some_and(|s| {
            op == Op::CancelRun || args["expected_status"].as_str() == Some(s.as_str())
        });
        return Ok(json!({"eligible":eligible,"status":status}));
    }
    if op == Op::Review {
        return super::reviews::agent_assessment(tx, agent, key, &args["data"], None).await;
    }
    if op == Op::Create {
        name(&args["data"]["name"], 300)?;
        let hash = Sha256::digest(defaults(tx, key, &args["data"]).await?.to_string());
        return Ok(json!({"eligible":true,"defaults":hex::encode(hash)}));
    }
    let case = matches!(
        op,
        Op::Duplicate | Op::CaseDelete | Op::CaseUpdate | Op::Restore
    );
    let revision = if matches!(op, Op::Update | Op::CaseUpdate) {
        &args["data"]["revision"]
    } else {
        &args["revision"]
    };
    let target = id(&args[if case { "case_id" } else { "dataset_id" }])?;
    let Some((dataset, rev)) = store::lock_dataset(tx, key, target, case).await.map_err(storage)? else {
        return Ok(json!({"eligible":false}));
    };
    let mut eligible = op == Op::CaseCreate || *revision == rev;
    let stamp = if case || matches!(op, Op::Clone | Op::Delete) {
        let (version, digest) = store::lock_revisions(tx, dataset, case.then_some(target))
            .await
            .map_err(storage)?;
        if case {
            eligible = version.is_some_and(|version| *revision == version);
        }
        digest
    } else {
        hex::encode(Sha256::digest([]))
    };
    if op == Op::Delete {
        eligible &= !store::has_active_runs(tx, dataset).await.map_err(storage)?;
    }
    Ok(json!({"eligible":eligible,"dataset":dataset,"revision":rev,"cases":stamp}))
}

pub(in crate::app::lab) async fn apply(
    tx: &mut Tx<'_>,
    agent: i32,
    work: Option<Uuid>,
    op: Op,
    key: &str,
    args: &Value,
) -> Result<Value, InferenceError> {
    let data = &args["data"];
    match op {
        Op::CancelOperation | Op::Content | Op::WorkAdd | Op::WorkRemove | Op::WorkDiagnoses => {
            return Err(INVALID);
        }
        Op::CancelRun => {
            let run = super::runs::cancel_locked(
                tx,
                key,
                id(&args["run_id"])?,
                None,
                &axum::http::HeaderMap::new(),
            )
            .await
            .map_err(|_| InferenceError::Storage)?;
            return Ok(json!(run));
        }
        Op::DeleteRun => {
            let run = id(&args["run_id"])?;
            super::runs::retire(tx, run, None).await.map_err(storage)?;
            return Ok(json!({"deleted":true,"run_id":run}));
        }
        Op::Review => {
            return super::reviews::agent_assessment(tx, agent, key, data, Some(work)).await;
        }
        Op::Create => {
            let preview = defaults(tx, key, data).await?;
            let row = store::NewDataset {
                mechanism: key,
                name: name(&data["name"], 300)?,
                description: data["description"].as_str().unwrap_or("").trim(),
                purpose: data["purpose"].as_str().unwrap_or("work"),
                suffix: preview["suffix"].as_str(),
                configuration: &preview["configuration"],
                parameters: &preview["parameters"],
            }
            .insert(tx, None)
            .await
            .map_err(storage)?;
            mcp::response(row)
        }
        Op::SourceImport | Op::TopicImport | Op::GenerateDataset | Op::StartCampaign | Op::CancelCampaign | Op::ProcessDataset => return Err(INVALID),
        Op::Restore => Box::pin(restore::source(tx, key, id(&args["case_id"])?, args)).await,
        Op::CaseCreate => {
            let template = create::template(key).map_err(|_| INVALID)?;
            let row = store::insert_case(
                tx,
                key,
                id(&args["dataset_id"])?,
                name(&data["name"], 400)?,
                template,
                None,
            )
            .await
            .map_err(storage)?
            .ok_or(INVALID)?;
            mcp::response(row)
        }
        Op::Update => {
            let target = id(&args["dataset_id"])?;
            let params = data
                .get("parameters")
                .map(|v| edit::parameters(key, v.clone()))
                .transpose()
                .map_err(|_| INVALID)?;
            let config = data
                .get("configuration")
                .map(|v| edit::validated_config(key, v.clone()))
                .transpose()
                .map_err(|_| INVALID)?;
            let mut row = store::DatasetPatch {
                name: data.get("name").map(|v| name(v, 300)).transpose()?,
                description: data["description"].as_str().map(str::trim),
                purpose: data["purpose"].as_str(),
                suffix: (key.ends_with("_executor") && data.get("prompt_suffix").is_some())
                    .then(|| data["prompt_suffix"].as_str().map(str::trim)),
                parameters: params.as_ref(),
                configuration: config.as_ref(),
            }
            .save(tx, target, None)
            .await
            .map_err(storage)?;
            configuration::resolve(tx, key, &mut row.configuration, &mut None)
                .await
                .map_err(|_| InferenceError::Storage)?;
            mcp::response(row)
        }
        Op::CaseUpdate => {
            let target = id(&args["case_id"])?;
            let validate = data["readiness"] == "ready"
                || data.get("input_data").is_some()
                || data.get("expected_output").is_some();
            let mut patch = store::CasePatch::default();
            if validate {
                let store::EditableCase { input, output, parameters, .. } =
                    store::lock_edit_case(tx, target, key, None, true)
                        .await
                        .map_err(storage)?
                        .ok_or(INVALID)?;
                let next = serde_json::from_value(data.get("input_data").cloned().unwrap_or(input))
                    .map_err(|_| INVALID)?;
                let parameters = edit::parameters(key, parameters).map_err(|_| INVALID)?;
                let (input, output) = super::case_edit::validate(
                    key,
                    next,
                    data.get("expected_output").cloned().unwrap_or(output),
                    &parameters,
                )
                .map_err(|_| INVALID)?;
                super::case_edit::check_plan(tx, key, &output)
                    .await
                    .map_err(|_| INVALID)?;
                patch.input = Some(input);
                patch.output = Some(output);
                patch.readiness = Some("ready");
            }
            if data["readiness"] == "draft" {
                patch.readiness = Some("draft");
            }
            let categories = data["categories"].as_array().map(|items| {
                let mut unique = Vec::new();
                for v in items {
                    if !unique.contains(v) {
                        unique.push(v.clone())
                    }
                }
                Value::Array(unique)
            });
            patch.categories = categories;
            patch.name = data.get("name").map(|v| name(v, 400)).transpose()?;
            patch.enabled = data["enabled"].as_bool();
            let saved = patch.save(tx, target, None).await.map_err(storage)?;
            mcp::response(saved)
        }
        Op::Duplicate => {
            let row = store::duplicate_case(tx, key, id(&args["case_id"])?, None, None)
                .await
                .map_err(storage)?
                .ok_or(INVALID)?;
            mcp::response(row)
        }
        Op::Clone => {
            let source = id(&args["dataset_id"])?;
            let base = mcp::query(tx, key, LabRead::DatasetGet, Some(source), None, agent, None).await?;
            let dest = store::clone_dataset(tx, source, name(&args["name"], 300)?, &base["configuration"])
                .await
                .map_err(storage)?;
            mcp::response(dest)
        }
        Op::CaseDelete | Op::Delete => {
            let case = op == Op::CaseDelete;
            let field = if case { "case_id" } else { "dataset_id" };
            let target = id(&args[field])?;
            if case {
                if !store::retire_case(tx, target, None, None).await.map_err(storage)? {
                    return Err(INVALID);
                }
            } else {
                store::retire_dataset(tx, target, None).await.map_err(storage)?;
            }
            Ok(json!({"deleted":true,(field):target}))
        }
    }
}
pub(in crate::app::lab) mod restore;
