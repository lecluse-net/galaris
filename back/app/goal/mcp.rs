//! Agent-facing lifecycle commands use the same Goal lock and outbox as HTTP.
use super::{commands, manual_run, read, referrers};
use crate::{
    app::{
        harness::contracts::InferenceError, services::native_capabilities::GoalChange as Change,
    },
    core::authorize,
};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use sqlx::{Postgres, Transaction};
use std::sync::LazyLock;
use uuid::Uuid;
mod delete;
mod update;
pub(crate) mod review;
pub(crate) mod question;
type Tx<'a> = Transaction<'a, Postgres>;
const DENIED: InferenceError = InferenceError::Forbidden;
const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid Goal parameters");
fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}
fn rejected(error: crate::core::http::ApiError) -> InferenceError {
    if error.status().is_server_error() {
        InferenceError::Storage
    } else {
        DENIED
    }
}
fn integer(v: &Value) -> Result<i32, InferenceError> {
    v.as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .filter(|n| *n > 0)
        .ok_or(INVALID)
}
pub(crate) fn schema(change: Change) -> Value {
    static INPUTS: LazyLock<Value> = LazyLock::new(|| {
        serde_json::from_str(include_str!("mcp_inputs.json")).expect("Goal inputs")
    });
    INPUTS[change.tool().name].clone()
}
pub(crate) fn preview(change: Change, args: &Value) -> String {
    let mut fields = vec![change.tool().name.to_owned()];
    for key in [
        "agent_id",
        "goal_id",
        "expected_revision",
        "service_code",
        "referrer_user_id",
        "title",
        "cycle_delay_seconds",
        "process_code",
        "clear_process",
        "active",
    ] {
        if !args[key].is_null() {
            fields.push(format!("{}={}", key, args[key]))
        }
    }
    fields.join(" · ")
}
fn referrer(args: &Value, connection: i32) -> Result<Value, InferenceError> {
    let display = args["referrer_display_name"].as_str().ok_or(INVALID)?.trim();
    if args["service_code"] != "chat" || !args["account_email"].is_null()
        || display.is_empty() || display.chars().count() > 500 || display.contains('\0')
    {
        return Err(INVALID);
    }
    Ok(json!({"type":"MESSENGER","connection_id":connection,
        "user_id":args["referrer_user_id"].as_str().ok_or(INVALID)?, "display_name":display}))
}

fn payload(args: &Value, connection: i32) -> Result<commands::NewGoal, InferenceError> {
    let mut input = json!({"agent_id":args["agent_id"],"title":args["title"],"description":args["description"],
        "referrer":referrer(args, connection)?});
    for key in [
        "active",
        "cycle_delay_seconds",
        "referrer_max_reminders",
        "schedule",
        "schedule_enabled",
    ] {
        if !args[key].is_null() {
            input[key] = args[key].clone();
        }
    }
    serde_json::from_value(input).map_err(|_| INVALID)
}
async fn selection(
    tx: &mut Tx<'_>,
    change: Change,
    agent: i32,
    args: &Value,
) -> Result<Option<commands::ScheduledProcess>, InferenceError> {
    if args.get("process_definition_id").is_some() {
        return Err(INVALID);
    }
    if let Some(clear) = args.get("clear_process")
        && (change != Change::Update || !clear.is_boolean())
    {
        return Err(INVALID);
    }
    if args["process_code"].is_null() {
        return Ok(None);
    }
    if !matches!(change, Change::Create | Change::Update) || args["clear_process"] == true {
        return Err(INVALID);
    }
    let code = args["process_code"].as_str()
        .filter(|s| !s.is_empty() && s.chars().count() <= 255)
        .ok_or(INVALID)?;
    commands::ScheduledProcess::resolve(tx, agent, code)
        .await.map_err(storage)?.map(Some).ok_or(DENIED)
}

pub(crate) async fn snapshot(
    tx: &mut Tx<'_>,
    caller: i32,
    user: i32,
    scope: &str,
    change: Change,
    args: &Value,
    operation: Uuid,
) -> Result<Value, InferenceError> {
    let auth:i32=sqlx::query_scalar("SELECT auth_version FROM public.users WHERE id=$1 AND is_active AND NOT invitation_pending FOR SHARE")
        .bind(user).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(DENIED)?;
    let global = authorize::lock_any(tx, user, None, manual_run::MANAGE_ALL)
        .await
        .map_err(storage)?;
    let id = if change == Change::Create {
        Uuid::new_v5(&operation, format!("goal:{caller}").as_bytes())
    } else {
        Uuid::parse_str(args["goal_id"].as_str().ok_or(INVALID)?.trim()).map_err(|_| INVALID)?
    };
    let current = commands::lock_target(tx, user, global, id)
        .await
        .map_err(storage)?;
    let deleted = if change == Change::Delete && current.is_none() {
        Some(delete::tombstone(tx, id, user, global).await?)
    } else {
        None
    };
    let agent = if let Some(state) = &deleted {
        integer(&state["agent_id"])?
    } else if change == Change::Create {
        integer(&args["agent_id"])?
    } else {
        current.as_ref().ok_or(DENIED)?.agent_id
    };
    let owner = if change == Change::Update && !args["agent_id"].is_null() {
        integer(&args["agent_id"])?
    } else {
        agent
    };
    for managed in std::iter::once(agent).chain((owner != agent).then_some(owner)) {
        if managed != caller {
            match scope {
                "team" => {
                    crate::app::agent::directory::management::lock_shared_team(tx, caller, managed)
                        .await?
                }
                "all" => {}
                _ => return Err(DENIED),
            }
        }
        commands::lock_managed_agent(tx, managed, user, global)
            .await
            .map_err(rejected)?;
    }
    if let Some(state) = deleted {
        return Ok(
            json!({"id":id,"operator":user,"auth":auth,"global":global,"agent":agent,"signature":state,"eligible":false}),
        );
    }
    let reroute = change == Change::Update && [
        "service_code", "referrer_user_id", "referrer_display_name", "account_email",
    ].iter().any(|key| !args[*key].is_null());
    let connection = if change == Change::Create || reroute {
        let channel = crate::app::messenger::native_room::lock_connection(tx, owner)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
        let connection = channel.connection_id();
        if change == Change::Create {
            payload(args, connection)?;
        } else {
            referrer(args, connection)?;
        }
        referrers::lock_requester(
            tx,
            owner,
            connection,
            args["referrer_user_id"].as_str().ok_or(INVALID)?,
        )
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
        Some(connection)
    } else {
        None
    };
    let (eligible, signature) = if let Some(row) = current {
        if row.agent_id != agent || !row.managed_mode() {
            return Err(DENIED);
        }
        let tracking = crate::app::document::load_goal_tracking_for_judgement(
            tx,
            id,
            agent,
            row.tracking_document_id,
        )
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
        if matches!(change, Change::Resume | Change::RunNow) {
            row.live_requester(tx)
                .await
                .map_err(storage)?
                .ok_or(DENIED)?;
        }
        let detail = read::detail(tx, id, user, global)
            .await
            .map_err(storage)?
            .ok_or(DENIED)?;
        let stamp = format!(
            "{:x}",
            Sha256::digest(json!([detail, tracking.revision, tracking.lock_version]).to_string())
        );
        (
            if change == Change::Delete {
                delete::available(tx, id).await?
            } else {
                change != Change::Create && integer(&args["expected_revision"])? == row.revision
            },
            Some(stamp),
        )
    } else {
        (change == Change::Create, None)
    };
    let mut state = json!({"id":id,"operator":user,"auth":auth,"global":global,"agent":agent,"connection":connection,"signature":signature,"eligible":eligible});
    if owner != agent {
        state["owner"] = json!(owner);
    }
    if let Some(process) = selection(tx, change, owner, args).await? {
        state["process"] = json!(process);
    }
    Ok(state)
}
pub(crate) async fn apply(
    tx: &mut Tx<'_>,
    change: Change,
    args: &Value,
    state: &Value,
) -> Result<Value, InferenceError> {
    if state["eligible"] != true {
        return Err(DENIED);
    }
    let id = serde_json::from_value(state["id"].clone()).map_err(|_| DENIED)?;
    let user = integer(&state["operator"])?;
    let global = state["global"] == true;
    let owner = integer(state.get("owner").unwrap_or(&state["agent"]))?;
    let process = selection(tx, change, owner, args).await?;
    if state["process"] != json!(process) {
        return Err(DENIED);
    }
    if change == Change::Delete {
        return delete::apply(tx, id, user).await;
    }
    if change == Change::Create {
        let input = payload(args, integer(&state["connection"])?)?;
        commands::create_as(tx, user, global, input, id, process)
            .await
            .map_err(rejected)?;
    } else if matches!(change, Change::Update | Change::Tracking) {
        update::apply(tx, id, change, args, state, process).await?;
    } else {
        let action = match change {
            Change::Pause => commands::Action::Pause,
            Change::Complete => commands::Action::Complete,
            Change::Resume => commands::Action::Resume,
            Change::RunNow => commands::Action::RunNow,
            _ => return Err(INVALID),
        };
        let actor = manual_run::Operator {
            user,
            role: None,
            auth_version: Some(serde_json::from_value(state["auth"].clone()).map_err(|_| DENIED)?),
        };
        commands::apply_as(
            tx,
            actor,
            global,
            id,
            integer(&args["expected_revision"])?,
            action,
        )
        .await
        .map_err(rejected)?;
    }
    let mut detail = read::detail(tx, id, user, global)
        .await
        .map_err(storage)?
        .ok_or(DENIED)?;
    if let Some(fields) = detail.as_object_mut() {
        // A human's private classification and scheduler internals are not agent fields.
        fields.insert("category_id".into(), Value::Null);
        fields.remove("manual_run_requested_at");
    }
    if let Some(data) = detail["referrer"].as_object_mut()
        && let Some(connection) = data.remove("connection_id").filter(|id| !id.is_null())
    {
        let code: Option<String> = sqlx::query_scalar(
            "SELECT s.code FROM connections c JOIN services s ON s.id=c.service_id
             WHERE c.id=$1 AND c.agent_id=$2",
        )
        .bind(integer(&connection)?)
        .bind(owner)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?;
        data.insert("service_code".into(), json!(code));
    }
    if detail.to_string().len() > 900_000 {
        return Err(DENIED);
    }
    crate::core::websocket::notify(tx, "goal.update", None, json!({"id":id}))
        .await
        .map_err(storage)?;
    Ok(detail)
}
