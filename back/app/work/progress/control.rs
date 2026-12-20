//! A delegated command owns one hold on a Work subtree. It cannot release a
//! user's hold, another agent's hold, or a scheduler wait.
use super::*;
mod conversation;
use crate::{
    app::{
        services::native_capabilities::WorkControl,
        work::{
            native_control, native_recovery,
            native_text::{LaunchError, WORKER},
        },
    },
    core::authorize,
};
pub(crate) use conversation::ConversationControl;
use sqlx::{Acquire, FromRow};

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Input {
    work_id: String,
    reason: Option<String>,
}

const UNAVAILABLE: InferenceError =
    InferenceError::InvalidRequest("Work unavailable for this command.");

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

fn launch_error(err: LaunchError) -> InferenceError {
    match err {
        LaunchError::Storage(_) => InferenceError::Storage,
        _ => UNAVAILABLE,
    }
}

pub(crate) async fn actor(
    db: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
) -> Result<i32, InferenceError> {
    let auth = authorize_work(db, claim).await?;
    locked_actor(db, &auth, lease).await
}

/// The caller must retain the Work and attempt locks in this transaction.
pub(crate) async fn locked_actor(
    db: &mut Tx<'_>,
    auth: &crate::app::work::inference::WorkAuthority,
    lease: Uuid,
) -> Result<i32, InferenceError> {
    if auth.leaf.is_some()
        || auth.text_only
        || auth.lease_token != lease
        || auth.lease_until <= chrono::Utc::now()
    {
        return Err(InferenceError::Forbidden);
    }
    let user = auth.requester_user_id.ok_or(InferenceError::Forbidden)?;
    if auth.agent_manager != user
        || !authorize::lock_any(db, user, None, &["WORK_EDIT"]).await.map_err(storage)?
    {
        return Err(InferenceError::Forbidden);
    }
    Ok(user)
}

#[derive(FromRow)]
struct Node {
    id: Uuid,
    revision: i32,
    status: String,
    paused: bool,
    leased: bool,
    reasons: Option<Value>,
    native: bool,
    root_or_delegated: bool,
}
impl Node {
    fn terminal(&self) -> bool {
        matches!(self.status.as_str(), "ERROR" | "SUCCESS")
    }
}

// Lock an entire generation before reading its children. The FK on parent_id
// prevents any new child from committing until this command has settled.
// SKIP LOCKED avoids two callers waiting on each other's held Work.
async fn tree(db: &mut Tx<'_>, root: Uuid, caller: Uuid) -> Result<Vec<Node>, InferenceError> {
    let mut ids = vec![root];
    let mut rows = Vec::new();
    for _ in 0..64 {
        if ids.contains(&caller) || rows.len() + ids.len() > 500 {
            return Err(UNAVAILABLE);
        }
        let nodes=sqlx::query_as::<_,Node>("SELECT w.id,w.revision,w.status::text AS status,w.paused,
            w.lease_token IS NOT NULL leased,w.data->'pause_reasons' AS reasons,
            COALESCE(w.lease_owner=$2 AND NOT w.cancel_requested,false) AS native,
            COALESCE(w.parent_id IS NULL OR (w.source_work_id=w.parent_id AND w.requester_agent_id<>w.agent_id
                AND w.data->'delegated'='true'::jsonb),false) AS root_or_delegated
            FROM public.work w WHERE w.id=ANY($1) AND w.deleted_at IS NULL
            ORDER BY w.id FOR UPDATE OF w SKIP LOCKED")
            .bind(&ids).bind(WORKER).fetch_all(&mut **db).await.map_err(storage)?;
        if nodes.len() != ids.len() || (rows.is_empty() && !nodes[0].root_or_delegated) {
            return Err(UNAVAILABLE);
        }
        rows.extend(nodes);
        ids = sqlx::query_scalar(
            "SELECT id FROM public.work WHERE parent_id=ANY($1) AND deleted_at IS NULL LIMIT 501",
        )
        .bind(&ids)
        .fetch_all(&mut **db)
        .await
        .map_err(storage)?;
        if ids.is_empty() {
            return Ok(rows);
        }
    }
    Err(UNAVAILABLE)
}

async fn hold(
    db: &mut Tx<'_>,
    row: &Node,
    user: i32,
    key: &str,
    pause: bool,
) -> Result<bool, InferenceError> {
    let mut reasons: Vec<String> = match &row.reasons {
        Some(value) => serde_json::from_value(value.clone()).map_err(|_| UNAVAILABLE)?,
        None if row.paused => vec!["user".into()],
        None => vec![],
    };
    if row.paused && reasons.is_empty() {
        reasons.push("user".into());
    }
    let matches_hold =
        |r: &String| r == key || (!pause && key == "user" && r.starts_with("agent:"));
    if reasons.iter().any(matches_hold) == pause {
        return Ok(false);
    }
    if row.leased
        && (!pause
            || !native_recovery::hold_active(db, row.id, user, row.paused)
                .await
                .map_err(storage)?)
    {
        return Err(UNAVAILABLE);
    }
    if pause {
        reasons.push(key.into())
    } else {
        reasons.retain(|name| !matches_hold(name));
        if reasons.is_empty() && row.status == "DISPATCH" {
            crate::app::work::native_text::retry::prepare_resume(db, row.id, user, None)
                .await
                .map_err(launch_error)?;
        }
    }
    let queued_chat: Option<bool> = sqlx::query_scalar("UPDATE public.work SET paused=$2,revision=revision+1,updated_by=$3,updated_at=clock_timestamp(),
       next_attempt_at=CASE WHEN NOT $2 AND status='DISPATCH' AND (data ? 'native_retry' OR data ? 'native_dispatch_wait') THEN clock_timestamp() ELSE next_attempt_at END,
       data=CASE WHEN $2 THEN jsonb_set(coalesce(data,'{}'),'{pause_reasons}',$4) ELSE data-'pause_reasons' END WHERE id=$1
       RETURNING CASE WHEN status='CREATE' AND attempt_count=0 AND NOT paused
          AND (messenger_connection_id IS NOT NULL OR data ? 'native_initial')
          AND lease_token IS NULL AND next_attempt_at IS NULL AND NOT cancel_requested
          THEN messenger_connection_id IS NOT NULL END")
        .bind(row.id).bind(!reasons.is_empty()).bind(user).bind(json!(reasons)).fetch_one(&mut **db).await.map_err(storage)?;
    let wake = queued_chat.map(|chat| if chat { "chat_work.wake" } else { "submission.wake" });
    native_control::changed_with_wake(db, row.id, wake).await?;
    Ok(true)
}

pub(crate) async fn apply(
    db: &mut Tx<'_>,
    claim: &WorkClaim,
    lease: Uuid,
    op: WorkControl,
    args: Value,
) -> Result<Value, InferenceError> {
    let user = actor(db, claim, lease).await?;
    let mut tx = db.begin().await.map_err(storage)?;
    let (id, input) = target(op, args)?;
    let rows = tree(&mut tx, id, claim.work_id).await?;
    let before = read::visible(&mut tx, claim, lease, &input.work_id).await?;
    let output = execute(&mut tx, claim.agent_id, user, op, input, rows, before).await?;
    actor(&mut tx, claim, lease).await?;
    tx.commit().await.map_err(storage)?;
    Ok(Value::String(output.to_string()))
}

pub(super) struct ExternalTarget {
    input: Input,
    rows: Vec<Node>,
    before: read::Row,
}

impl ExternalTarget {
    pub(super) async fn lock(
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
        caller: Uuid,
        op: WorkControl,
        args: Value,
    ) -> Result<Self, InferenceError> {
        let (id, input) = target(op, args)?;
        let rows = tree(tx, id, caller).await?;
        // A personal grant cannot authorize a different agent, a project,
        // a conversation, or a subtree containing other actors.
        if rows.len() != 1
            || super::super::inference::tool_effects::personal_reader(tx, agent, id)
                .await
                .map_err(storage)?
                != Some(user)
        {
            return Err(UNAVAILABLE);
        }
        let before = read::visible_for_agent(tx, agent, id, &input.work_id).await?;
        Ok(Self {
            input,
            rows,
            before,
        })
    }
    pub(super) async fn apply(
        self,
        tx: &mut Tx<'_>,
        agent: i32,
        user: i32,
        op: WorkControl,
    ) -> Result<Value, InferenceError> {
        execute(tx, agent, user, op, self.input, self.rows, self.before).await
    }
}

fn target(op: WorkControl, args: Value) -> Result<(Uuid, Input), InferenceError> {
    if op != WorkControl::Cancel && args.get("reason").is_some() {
        return Err(UNAVAILABLE);
    }
    let input: Input = serde_json::from_value(args).map_err(|_| UNAVAILABLE)?;
    let uri = &input.work_id;
    let id = uri
        .strip_prefix("galaris://work/")
        .and_then(|raw| Uuid::parse_str(raw).ok())
        .filter(|id| *uri == format!("galaris://work/{id}"))
        .ok_or(UNAVAILABLE)?;
    Ok((id, input))
}

async fn execute(
    tx: &mut Tx<'_>,
    agent: i32,
    user: i32,
    op: WorkControl,
    input: Input,
    rows: Vec<Node>,
    before: read::Row,
) -> Result<Value, InferenceError> {
    let uri = &input.work_id;
    let root = &rows[0];
    let id = root.id;
    let mut action = "unchanged";
    let key = format!("agent:{}:{id}", agent);
    let mut stopped = Vec::new();
    let releasable = root
        .reasons
        .as_ref()
        .and_then(Value::as_array)
        .is_some_and(|r| r.iter().any(|s| s.as_str() == Some(key.as_str())));
    if !root.terminal() && (op != WorkControl::Resume || releasable) {
        if op == WorkControl::Pause {
            action = "paused";
        }
        let mut reason = input
            .reason
            .unwrap_or_default()
            .split_whitespace()
            .collect::<Vec<_>>()
            .join(" ");
        if reason.contains('\0') {
            return Err(UNAVAILABLE);
        }
        if reason.chars().count() > 1000 {
            reason = format!(
                "{}...",
                reason.chars().take(997).collect::<String>().trim_end()
            )
        }
        let mut message = format!("Stopped by agent {}.", agent);
        if !reason.is_empty() {
            message.push(' ');
            message.push_str(&reason);
        }
        for row in rows.iter().rev().filter(|w| !w.terminal()) {
            if !row.native {
                return Err(UNAVAILABLE);
            }
            if op == WorkControl::Cancel {
                native_control::cancel_in(tx, row.id, user, true, row.revision, &message, true)
                    .await
                    .map_err(|err| match err {
                        LaunchError::Storage(_) => InferenceError::Storage,
                        _ => UNAVAILABLE,
                    })?;
                stopped.push(row.id);
            } else if hold(tx, row, user, &key, op == WorkControl::Pause).await? && row.id == id {
                action = if op == WorkControl::Pause {
                    "paused"
                } else {
                    "resumed"
                };
            }
        }
    }
    let output = if op == WorkControl::Cancel {
        let mut body = json!({"id":id,"resource_uri":uri,"stopped":!stopped.is_empty(),"agent_id":before.payload["agent_id"],"requester_agent_id":before.payload["requester_agent_id"]});
        if stopped.is_empty() {
            body["status"] = json!(root.status);
            body["message"] = json!("Work already terminal.");
        } else {
            stopped.reverse();
            body["message"] = json!(format!("Stopped {} work item(s).", stopped.len()));
            body["stopped_work_ids"] = json!(stopped);
            body["stopped_work_uris"] = json!(
                stopped
                    .iter()
                    .map(|id| format!("galaris://work/{id}"))
                    .collect::<Vec<_>>()
            );
            body["cancelled_running_work_ids"] = json!([]);
        }
        body
    } else {
        let row = read::visible_for_agent(tx, agent, id, uri).await?;
        let mut body = read::render(tx, row).await?;
        body["action"] = json!(action);
        body
    };
    Ok(output)
}
