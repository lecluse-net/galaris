//! Dataset and case commands share the HTTP templates and read projections.
//! The actor is recorded on lab_commands. Never write a human creator for an agent.
use super::{create, edit, mcp};
use crate::app::{
    harness::contracts::InferenceError,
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
        let status:Option<String>=sqlx::query_scalar("SELECT r.status FROM lab_evaluation_runs r JOIN lab_evaluation_datasets d ON d.id=r.dataset_id
            WHERE r.id=$1 AND d.mechanism=$2 AND d.deleted_at IS NULL AND r.deleted_at IS NULL FOR UPDATE OF r FOR SHARE OF d")
            .bind(run).bind(key).fetch_optional(&mut **tx).await.map_err(storage)?;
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
    let row:Option<(Uuid,i32)>=sqlx::query_as("SELECT id,revision FROM lab_evaluation_datasets
        WHERE id=CASE WHEN $3 THEN (SELECT dataset_id FROM lab_evaluation_cases WHERE id=$1 AND deleted_at IS NULL) ELSE $1 END
        AND mechanism=$2 AND deleted_at IS NULL FOR UPDATE").bind(target).bind(key).bind(case)
        .fetch_optional(&mut **tx).await.map_err(storage)?;
    let Some((dataset, rev)) = row else {
        return Ok(json!({"eligible":false}));
    };
    let mut eligible = op == Op::CaseCreate || *revision == rev;
    let mut stamp = Sha256::new();
    if case || matches!(op, Op::Clone | Op::Delete) {
        let rows:Vec<(Uuid,i32)>=sqlx::query_as("SELECT id,revision FROM lab_evaluation_cases WHERE dataset_id=$1 AND deleted_at IS NULL AND (NOT $2 OR id=$3) ORDER BY id FOR UPDATE")
            .bind(dataset).bind(case).bind(target).fetch_all(&mut **tx).await.map_err(storage)?;
        if case {
            eligible = rows.first().is_some_and(|(_, r)| *revision == *r)
        }
        for (id, r) in rows {
            stamp.update(id.as_bytes());
            stamp.update(r.to_be_bytes())
        }
    }
    if op == Op::Delete {
        eligible &= !sqlx::query_scalar::<_,bool>("SELECT EXISTS(SELECT FROM lab_evaluation_runs WHERE dataset_id=$1 AND deleted_at IS NULL AND status IN ('queued','running'))")
            .bind(dataset).fetch_one(&mut **tx).await.map_err(storage)?;
    }
    Ok(
        json!({"eligible":eligible,"dataset":dataset,"revision":rev,"cases":hex::encode(stamp.finalize())}),
    )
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
    let mut read = LabRead::DatasetGet;
    let target: Uuid = match op {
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
            sqlx::query_scalar("INSERT INTO lab_evaluation_datasets(id,mechanism,name,description,purpose,prompt_suffix,configuration,parameters)
            VALUES(gen_random_uuid(),$1,$2,$3,$4,$5,$6,$7) RETURNING id")
                .bind(key).bind(name(&data["name"],300)?).bind(data["description"].as_str().unwrap_or("").trim())
                .bind(data["purpose"].as_str().unwrap_or("work")).bind(preview["suffix"].as_str())
                .bind(&preview["configuration"]).bind(&preview["parameters"]).fetch_one(&mut **tx).await.map_err(storage)?
        }
        Op::SourceImport | Op::TopicImport | Op::GenerateDataset | Op::StartCampaign | Op::CancelCampaign | Op::ProcessDataset => return Err(INVALID),
        Op::Restore => {
            read = LabRead::CaseGet;
            let case = id(&args["case_id"])?;
            if let Some(conflict) = Box::pin(restore::source(tx, key, case, args)).await? {
                return Ok(conflict);
            }
            case
        }
        Op::CaseCreate => {
            read = LabRead::CaseGet;
            let template = create::template(key).map_err(|_| INVALID)?;
            sqlx::query_scalar("INSERT INTO lab_evaluation_cases(id,dataset_id,name,readiness,input_data,expected_output)
                VALUES(gen_random_uuid(),$1,$2,'draft',$3,$4) RETURNING id")
                .bind(id(&args["dataset_id"])?).bind(name(&data["name"],400)?).bind(&template.input_data)
                .bind(&template.expected_output).fetch_one(&mut **tx).await.map_err(storage)?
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
            sqlx::query("WITH patch AS (SELECT id,coalesce($2,name) AS n,coalesce($3,description) AS d,coalesce($4,purpose) AS p,
                CASE WHEN $5 THEN $6 ELSE prompt_suffix END AS s,coalesce($7,parameters) AS params,coalesce($8,configuration) AS cfg
                FROM lab_evaluation_datasets WHERE id=$1)
                UPDATE lab_evaluation_datasets t SET name=n,description=d,purpose=p,prompt_suffix=s,parameters=params,configuration=cfg,
                revision=revision+1,updated_at=now(),updated_by=NULL FROM patch WHERE t.id=patch.id
                AND (name,description,purpose,prompt_suffix,parameters,configuration) IS DISTINCT FROM (n,d,p,s,params,cfg)")
                .bind(target).bind(data.get("name").map(|v|name(v,300)).transpose()?)
                .bind(data["description"].as_str().map(str::trim)).bind(data["purpose"].as_str())
                .bind(key.ends_with("_executor")&&data.get("prompt_suffix").is_some()).bind(data["prompt_suffix"].as_str().map(str::trim))
                .bind(params).bind(config).execute(&mut **tx).await.map_err(storage)?;
            target
        }
        Op::CaseUpdate => {
            read = LabRead::CaseGet;
            let target = id(&args["case_id"])?;
            let validate = data["readiness"] == "ready"
                || data.get("input_data").is_some()
                || data.get("expected_output").is_some();
            let (mut input, mut output, mut readiness): (Value, Value, String) = sqlx::query_as(
                "SELECT input_data,expected_output,readiness FROM lab_evaluation_cases WHERE id=$1",
            )
            .bind(target)
            .fetch_one(&mut **tx)
            .await
            .map_err(storage)?;
            if validate {
                let next = serde_json::from_value(data.get("input_data").cloned().unwrap_or(input))
                    .map_err(|_| INVALID)?;
                let parameters=sqlx::query_scalar("SELECT d.parameters FROM lab_evaluation_datasets d JOIN lab_evaluation_cases c ON c.dataset_id=d.id WHERE c.id=$1").bind(target).fetch_one(&mut **tx).await.map_err(storage)?;
                let parameters = edit::parameters(key, parameters).map_err(|_| INVALID)?;
                (input, output) = super::case_edit::validate(
                    key,
                    next,
                    data.get("expected_output").cloned().unwrap_or(output),
                    &parameters,
                )
                .map_err(|_| INVALID)?;
                super::case_edit::check_plan(tx, key, &output)
                    .await
                    .map_err(|_| INVALID)?;
                readiness = "ready".into();
            }
            if data["readiness"] == "draft" {
                readiness = "draft".into()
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
            sqlx::query("UPDATE lab_evaluation_cases SET name=coalesce($2,name),categories=coalesce($3,categories),
                input_data=$4,expected_output=$5,readiness=$6,enabled=coalesce($7,enabled),revision=revision+1,updated_at=now(),updated_by=NULL
                WHERE id=$1 AND (name,categories,input_data,expected_output,readiness,enabled)
                IS DISTINCT FROM (coalesce($2,name),coalesce($3,categories),$4,$5,$6,coalesce($7,enabled))")
                .bind(target).bind(data.get("name").map(|v|name(v,400)).transpose()?).bind(categories)
                .bind(input).bind(output).bind(readiness).bind(data["enabled"].as_bool()).execute(&mut **tx).await.map_err(storage)?;
            target
        }
        Op::Clone | Op::Duplicate => {
            let duplicate = op == Op::Duplicate;
            let source = id(&args[if duplicate { "case_id" } else { "dataset_id" }])?;
            let dest = if duplicate {
                read = LabRead::CaseGet;
                None
            } else {
                let base = mcp::query(
                    tx,
                    key,
                    LabRead::DatasetGet,
                    Some(source),
                    None,
                    agent,
                    None,
                )
                .await?;
                Some(sqlx::query_scalar::<_,Uuid>("INSERT INTO lab_evaluation_datasets(id,mechanism,name,description,purpose,prompt_suffix,configuration,parameters)
                    SELECT gen_random_uuid(),mechanism,$2,description,purpose,prompt_suffix,$3,parameters FROM lab_evaluation_datasets WHERE id=$1 RETURNING id")
                    .bind(source).bind(name(&args["name"],300)?).bind(&base["configuration"]).fetch_one(&mut **tx).await.map_err(storage)?)
            };
            let copies:Vec<Uuid>=sqlx::query_scalar("INSERT INTO lab_evaluation_cases(id,dataset_id,derived_from_case_id,source_work_id,
                source_work_revision,name,enabled,readiness,categories,input_data,expected_output,reference,source_capture)
                SELECT gen_random_uuid(),coalesce($2::uuid,dataset_id),id,source_work_id,source_work_revision,
                CASE WHEN $3 THEN left(name,393) || ' — copy' ELSE name END,enabled,readiness,categories,input_data,expected_output,reference,source_capture
                FROM lab_evaluation_cases WHERE (CASE WHEN $3 THEN id ELSE dataset_id END)=$1 AND deleted_at IS NULL ORDER BY created_at,id RETURNING id")
                .bind(source).bind(dest).bind(duplicate).fetch_all(&mut **tx).await.map_err(storage)?;
            dest.or_else(|| copies.first().copied()).ok_or(INVALID)?
        }
        Op::CaseDelete | Op::Delete => {
            let case = op == Op::CaseDelete;
            let field = if case { "case_id" } else { "dataset_id" };
            let target = id(&args[field])?;
            if !case {
                sqlx::query("UPDATE lab_evaluation_datasets SET deleted_at=now(),revision=revision+1 WHERE id=$1")
                .bind(target).execute(&mut **tx).await.map_err(storage)?;
            }
            sqlx::query("UPDATE lab_evaluation_cases SET deleted_at=now(),revision=revision+1 WHERE (CASE WHEN $2 THEN id ELSE dataset_id END)=$1 AND deleted_at IS NULL")
                .bind(target).bind(case).execute(&mut **tx).await.map_err(storage)?;
            return Ok(json!({"deleted":true,(field):target}));
        }
    };
    mcp::query(tx, key, read, Some(target), None, agent, None).await
}
pub(in crate::app::lab) mod restore;
