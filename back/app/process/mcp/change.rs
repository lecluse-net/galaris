//! Administrative assignments only. A native BPMN definition can be
//! archived, never replaced with an external workflow.
mod analysis;
mod controls;
mod definitions;
mod delete;
pub(crate) mod discovery;
mod retry;
mod sharing;
mod signal;
mod start;
use super::*;
use crate::app::services::native_capabilities::ProcessChange as Change;
use uuid::Uuid;

pub(crate) fn schema(op: Change) -> Value {
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("change_inputs.json")).expect("Process command schemas")
    });
    INPUTS[op.tool().name].clone()
}
pub(crate) fn preview(op: Change, args: &Value) -> String {
    let mut parts = vec![op.tool().name.to_owned()];
    for key in [
        "event_id", "name", "correlation",
        "start_event_id",
        "run_id",
        "action",
        "nodes",
        "command_key",
        "process_id",
        "code",
        "title",
        "expected_revision",
        "revision",
        "archived",
        "process_code",
        "target_agent_id",
        "access",
        "agent_id",
        "service_code",
        "workflow_id",
        "label",
    ] {
        if !args[key].is_null() {
            parts.push(format!("{}={}", key, args[key]))
        }
    }
    if matches!(op, Change::Create | Change::Sync) && args["service_code"].is_null() {
        parts.push("service_code=n8n".into())
    }
    if args["clear_description"] == true {
        parts.push("clear_description".into())
    }
    parts.join(" · ")
}
fn database(error: sqlx::Error) -> InferenceError {
    match error.as_database_error().and_then(|e| e.code()).as_deref() {
        Some("55P03" | "23505") => DENIED,
        _ => InferenceError::Storage,
    }
}
pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    agent: i32,
    level: &str,
    op: Change,
    args: &Value,
    operation: Uuid,
    encryption: Option<&crate::core::params::crypto::Encryption>,
) -> Result<Value, InferenceError> {
    if op==Change::Signal{return Box::pin(signal::snapshot(tx,agent,args)).await;}
    if op == Change::Sync {
        return Err(DENIED);
    }
    if op == Change::DeleteRun {
        return delete::snapshot(tx, level, args).await;
    }
    if matches!(op, Change::Retry | Change::AdminRetry) {
        return retry::snapshot(tx, agent, level, op, args, operation, encryption).await;
    }
    if matches!(op, Change::Analyze | Change::AdminAnalyze | Change::Refresh) {
        return analysis::snapshot(tx, agent, level, op, args).await;
    }
    if op.launch() {
        return start::snapshot(tx, agent, level, op, args, encryption).await;
    }
    if op.run() {
        return controls::snapshot(tx, agent, level, op, args).await;
    }
    if op == Change::Share {
        return sharing::snapshot(tx, agent, args).await;
    }
    if op.owner() {
        return definitions::snapshot(tx, agent, op, args).await;
    }
    for key in ["workflow_id", "label"] {
        if let Some(value) = args[key].as_str()
            && (value.is_empty() || value.chars().count() > 255)
        {
            return Err(INVALID);
        }
    }
    if args["clear_description"] == true && !args["description"].is_null() {
        return Err(INVALID);
    }
    let global = level == "all";
    if (op == Change::Create || !args["workflow_id"].is_null() || !args["service_code"].is_null())
        && !global
    {
        return Err(DENIED);
    }
    if op == Change::Edit
        && args["clear_description"] != true
        && [
            "label",
            "agent_id",
            "description",
            "service_code",
            "workflow_id",
        ]
        .iter()
        .all(|k| args[*k].is_null())
    {
        return Err(INVALID);
    }
    let allowed = match level {
        "all" => None,
        "team" => Some(active_team_agent_ids(tx, agent).await.map_err(storage)?),
        "personal" => Some(vec![agent]),
        _ => return Err(DENIED),
    };
    let id = if op == Change::Create {
        None
    } else {
        Some(integer(&args["process_id"])?)
    };
    let mut current = Value::Null;
    if let Some(id) = id {
        current=sqlx::query_scalar("SELECT jsonb_build_object('agent',d.agent_id,'service',s.code,'workflow',d.engine_process_id,
          'native',d.code IS NOT NULL,'deleted',d.deleted_at IS NOT NULL,'stamp',encode(sha256(convert_to(to_jsonb(d)::text,'UTF8')),'hex'))
          FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id WHERE d.id=$1 AND ($2::int[] IS NULL OR d.agent_id=ANY($2)) FOR UPDATE OF d NOWAIT")
          .bind(id).bind(&allowed).fetch_optional(&mut **tx).await.map_err(database)?.ok_or(DENIED)?;
        if current["native"] == true && op != Change::Delete {
            return Err(DENIED);
        }
    }
    let target = if args["agent_id"].is_null() {
        &current["agent"]
    } else {
        &args["agent_id"]
    };
    let owner = if target.is_null() && global {
        None
    } else {
        let selected = integer(target)?;
        if allowed
            .as_ref()
            .is_some_and(|group| !group.contains(&selected))
        {
            return Err(DENIED);
        }
        let identity:(i32,i32)=sqlx::query_as("SELECT id,authorization_version FROM public.agents WHERE id=$1 AND deleted_at IS NULL FOR SHARE")
            .bind(selected).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
        Some(identity)
    };
    if level == "team" {
        for selected in [&current["agent"], target] {
            let id = integer(selected)?;
            if id != agent {
                crate::app::agent::directory::management::lock_shared_team(tx, agent, id).await?;
            }
        }
    }
    let code = args["service_code"]
        .as_str()
        .or(current["service"].as_str())
        .unwrap_or("n8n");
    if !matches!(code, "n8n" | "fake")
        && !(op == Change::Delete && current["native"] == true && code == "galaris")
    {
        return Err(DENIED);
    }
    let (service,stamp):(i32,String)=sqlx::query_as("SELECT id,encode(sha256(convert_to(to_jsonb(s)::text,'UTF8')),'hex') FROM public.services s WHERE s.code=$1 FOR SHARE")
        .bind(code).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let workflow = args["workflow_id"]
        .as_str()
        .or(current["workflow"].as_str())
        .ok_or(INVALID)?;
    let conflict:Option<String>=sqlx::query_scalar("SELECT encode(sha256(convert_to(to_jsonb(d)::text,'UTF8')),'hex') FROM public.process_definitions d
        WHERE service_id=$1 AND engine_process_id=$2 AND deleted_at IS NULL AND id IS DISTINCT FROM $3 FOR SHARE NOWAIT")
        .bind(service).bind(workflow).bind(id).fetch_optional(&mut **tx).await.map_err(database)?;
    Ok(
        json!({"eligible":conflict.is_none()&&current["deleted"]!=true,"conflict":conflict,"current":current,"target":owner,"service":service,"stamp":stamp}),
    )
}

pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    manager: i32,
    op: Change,
    args: &Value,
    before: &Value,
    work: Option<Uuid>,
    operation: Uuid,
    encryption: Option<&crate::core::params::crypto::Encryption>,
) -> Result<Value, InferenceError> {
    if matches!(op, Change::Retry | Change::AdminRetry) {
        return retry::apply(tx, op, args, before, work, operation, encryption).await;
    }
    if op.launch() {
        return start::apply(tx, args, before, work).await;
    }
    if op==Change::Signal{return Box::pin(signal::apply(tx,args,before)).await;}
    if before["eligible"] != true {
        return Err(DENIED);
    }
    if op == Change::DeleteRun {
        return delete::apply(tx, manager, args, before).await;
    }
    if matches!(op, Change::Analyze | Change::AdminAnalyze | Change::Refresh) {
        return analysis::apply(tx, op, args, before).await;
    }
    if op == Change::Share {
        return sharing::apply(tx, manager, args, before).await;
    }
    if op.run() {
        return controls::apply(tx, op, args, before).await;
    }
    if op.owner() {
        return definitions::apply(tx, manager, op, args, before).await;
    }
    let service = integer(&before["service"])?;
    let owner = if before["target"].is_null() {
        None
    } else {
        Some(integer(&before["target"][0])?)
    };
    let label = args["label"].as_str();
    let workflow = args["workflow_id"].as_str();
    let description = args["description"].as_str();
    let id:i32=match op{
        Change::Signal|Change::Sync|Change::DeleteRun|Change::Retry|Change::AdminRetry|Change::Analyze|Change::AdminAnalyze|Change::Refresh|Change::Start|Change::AdminStart|Change::Control|Change::Cancel|Change::AdminCancel|Change::Share|Change::New|Change::Save|Change::Restore|Change::Archive=>return Err(DENIED),
        Change::Create=>sqlx::query_scalar("WITH share AS (INSERT INTO public.share_configs(id,resource_kind) VALUES($1,'process') RETURNING id)
          INSERT INTO public.process_definitions(share_id,share_kind,agent_id,service_id,engine_process_id,label,description,created_by)
          SELECT id,'process',$2,$3,$4,$5,nullif($6,''),$7 FROM share RETURNING id")
          .bind(Uuid::new_v4()).bind(owner).bind(service).bind(workflow).bind(label).bind(description).bind(manager).fetch_one(&mut **tx).await.map_err(database)?,
        Change::Edit=>sqlx::query_scalar("UPDATE public.process_definitions SET agent_id=$2,service_id=$3,engine_process_id=coalesce($4,engine_process_id),
          label=coalesce($5,label),description=CASE WHEN $6 THEN NULL ELSE coalesce($7,description) END,updated_by=$8,updated_at=clock_timestamp()
          WHERE id=$1 AND code IS NULL AND deleted_at IS NULL RETURNING id")
          .bind(integer(&args["process_id"])?).bind(owner).bind(service).bind(workflow).bind(label).bind(args["clear_description"]==true).bind(description).bind(manager)
          .fetch_one(&mut **tx).await.map_err(database)?,
        Change::Delete=>{
            let id=integer(&args["process_id"])?;
            sqlx::query("UPDATE public.process_definitions SET archived=code IS NOT NULL OR archived,updated_at=clock_timestamp(),updated_by=$2,
               deleted_at=CASE WHEN code IS NULL THEN clock_timestamp() END,deleted_by=CASE WHEN code IS NULL THEN $2 END WHERE id=$1 AND deleted_at IS NULL")
               .bind(id).bind(manager).execute(&mut **tx).await.map_err(database)?;
            return Ok(json!({"process_id":id,"deleted":true}))
        },
    };
    let row:Metadata=sqlx::query_as("SELECT d.id,d.agent_id,d.service_id,s.code AS service_code,d.engine_process_id,d.label,d.description,d.created_at,d.updated_at
        FROM public.process_definitions d JOIN public.services s ON s.id=d.service_id WHERE d.id=$1").bind(id).fetch_one(&mut **tx).await.map_err(storage)?;
    Ok(json!(row))
}
