//! Apply a revision checked under lock to a queued or manually held, unclaimed Chat Work. The linked
//! source remains immutable. Admission replays the ordered amendments.
use super::*;
use crate::app::{
    orchestration::checkpoint::effects::EffectCall, mcp::native::ToolReceipt, orchestration::work::chat_admission,
};
use sha2::{Digest, Sha256};
use sqlx::FromRow;

const INVALID: InferenceError = InferenceError::InvalidRequest("Invalid amendment");
const HEADING: &str = "Additional instructions received after this work item was created:";

#[derive(Deserialize)]
struct Change {
    disposition: String,
    objective: String,
    agent_id: Option<i32>,
    project_task_uri: Option<String>,
    target_work_id: Option<String>,
    expected_revision: Option<i32>,
    reason: Option<String>,
}

impl Change {
    fn from_call(call: &EffectCall) -> Result<Self, InferenceError> {
        let mut change =
            Self::deserialize(Value::Object(call.arguments.clone())).map_err(|_| INVALID)?;
        change.objective = change.objective.trim().to_owned();
        if change.objective.is_empty()
            || change.objective.contains('\0')
            || change.reason.as_deref().is_some_and(|s| s.contains('\0'))
            || change.agent_id.is_some()
            || change.project_task_uri.is_some()
            || !matches!(
                change.disposition.as_str(),
                "AMEND_CURRENT" | "AMEND_QUEUED"
            )
        {
            return Err(INVALID);
        }
        Ok(change)
    }

    fn key(&self) -> String {
        let parts = [
            self.disposition.as_str(),
            self.target_work_id.as_deref().unwrap_or("").trim(),
            self.objective.as_str(),
            self.reason.as_deref().unwrap_or(""),
        ];
        format!(
            "amend:{}",
            hex::encode(&Sha256::digest(parts.join("\x1f").as_bytes())[..16])
        )
    }

    fn target(&self) -> Option<Uuid> {
        let source = self.target_work_id.as_deref()?.trim();
        Uuid::parse_str(source.strip_prefix("galaris://work/").unwrap_or(source)).ok()
    }

    fn conflict(&self, code: &str) -> Value {
        Value::String(json!({"created":false,"amended":false,"action":"CONFLICT","requested_action":self.disposition,"conflict":code,
            "next_action":"Re-read the work items in this conversation and reassess the requested action."}).to_string())
    }
}

#[derive(FromRow)]
struct Amendment {
    instruction: String,
    idempotency_key: String,
    at: String,
}

impl Amendment {
    fn append(
        &self,
        work: Uuid,
        objective: &mut String,
        data: &mut Value,
        prompt: &mut String,
    ) -> Result<(), InferenceError> {
        let n = data["amendment_count"].as_u64().unwrap_or_default();
        let scope = data.get_mut("execution_scope").ok_or(INVALID)?;
        let revision = n.checked_add(2).ok_or(INVALID)?;
        if scope["revision"] != n + 1
            || super::super::native_create::inherited(scope).is_err()
            || scope["source_work_id"] != json!(work)
        {
            return Err(INVALID);
        }
        let requirements = scope["requirements"]
            .as_array_mut()
            .filter(|v| v.len() as u64 == n + 1)
            .ok_or(INVALID)?;
        requirements.push(
            json!({"key":format!("amendment-{revision}"),"instruction":self.instruction,
            "source_reference":format!("galaris://work/{work}/amendment/{}",self.idempotency_key)}),
        );
        scope["revision"] = json!(revision);
        data["amendment_count"] = json!(n + 1);
        data["last_amended_at"] = json!(self.at);
        if n == 0 {
            objective.push_str(&format!("<p>{HEADING}</p>"));
            prompt.push_str(&format!("\n\n{HEADING}"));
        }
        let escaped = self
            .instruction
            .replace('&', "&amp;")
            .replace('<', "&lt;")
            .replace('>', "&gt;");
        objective.push_str(&format!("<p>- {escaped}</p>"));
        prompt.push_str(&format!("\n- {}", self.instruction));
        Ok(())
    }
}

pub(in crate::app::orchestration::work) async fn replay(
    db: &mut Tx<'_>,
    work: Uuid,
    objective: &mut String,
    data: &mut Value,
    prompt: &mut String,
) -> Result<(), InferenceError> {
    let rows=sqlx::query_as::<_,Amendment>("SELECT instruction,idempotency_key,to_jsonb(applied_at)#>>'{}' AS at
        FROM public.work_amendments WHERE work_id=$1 AND source_kind='conversation_round' AND disposition IN ('AMEND_QUEUED','AMEND_CURRENT')
        AND applied_at IS NOT NULL ORDER BY applied_at,id FOR SHARE")
        .bind(work).fetch_all(&mut **db).await.map_err(|_|InferenceError::Storage)?;
    for change in rows {
        change.append(work, objective, data, prompt)?;
    }
    Ok(())
}

#[derive(FromRow)]
struct Target {
    source_work_id: Option<Uuid>,
    objective: String,
    data: Value,
    revision: i32,
    paused: bool,
    eligible: bool,
}

async fn target(
    tx: &mut Tx<'_>,
    id: Uuid,
    agent: i32,
    user: i32,
    room: Uuid,
    round: Uuid,
) -> Result<Option<Target>, InferenceError> {
    let target: Option<Target> = sqlx::query_as(concat!("SELECT w.source_work_id,coalesce(w.objective,'') objective,coalesce(w.data,'{}'::jsonb) data,w.revision,w.paused,
        coalesce((w.status='CREATE' AND w.attempt_count=0 AND w.lease_owner=$5
        AND w.lease_token IS NULL AND w.lease_expires_at IS NULL AND w.next_attempt_at IS NULL
        AND w.objective_media_type='text/html' AND NOT w.cancel_requested
        AND (NOT w.paused OR w.data->'pause_reasons'='[\"user\"]'::jsonb)
        AND w.plan IS NULL AND w.dispatch_result IS NULL AND w.execution_result IS NULL
        AND NOT w.ai AND NOT w.auto_approve AND w.contact_memory_item_id IS NOT DISTINCT FROM current_round.contact_memory_item_id
        AND w.goal_id IS NULL
        AND w.requester_agent_id IS NULL AND w.project_task_id IS NULL
        AND w.data->>'origin'='conversation' AND w.message_platform='internal'
        AND NOT EXISTS(SELECT FROM public.work_attempts a WHERE a.work_id=w.id)
        AND NOT EXISTS(SELECT FROM public.work child WHERE child.parent_id=w.id AND child.deleted_at IS NULL)
        AND EXISTS(SELECT FROM public.conversation_work_links l WHERE l.work_id=w.id
            AND l.action_key=w.data->>'conversation_action_key'
            AND (w.topic_id IS NOT DISTINCT FROM r.topic_id OR ",
            crate::app::dream::live::topic_at_admission!("w.topic_id", "w.messenger_message_id", "l.round_id"),
            " IS NOT DISTINCT FROM r.topic_id)
            AND ((w.source_work_id IS NULL AND l.action_key ~ '^(direct-)?submit:[0-9a-f]{32}$')
                OR (w.source_work_id IS NOT NULL AND l.action_key ~ '^replace:[0-9a-f]{32}$'))
            AND l.notification_state='IDLE'
            AND to_jsonb(l.round_id)=w.data->'conversation_round_id' FOR SHARE OF l)),false) eligible
       FROM public.work w JOIN public.messenger_rooms r ON r.connection_id=w.messenger_connection_id
       JOIN public.conversation_rounds current_round ON current_round.id=$6 AND current_round.room_id=r.id
         AND current_round.requester_user_id=$3
       WHERE w.id=$1 AND w.deleted_at IS NULL AND w.agent_id=$2 AND w.requester_user_id=$3
         AND w.parent_id IS NULL AND w.message_group_id=$4::uuid::text AND r.id=$4 AND r.deleted_at IS NULL
       FOR NO KEY UPDATE OF w FOR SHARE OF r,current_round"))
        .bind(id).bind(agent).bind(user).bind(room).bind(chat_admission::OWNER).bind(round)
        .fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
    if let Some(old) = target.as_ref().and_then(|row| row.source_work_id)
        && !chat_admission::replacement::confirmed(tx, id, old)
            .await
            .map_err(|_| InferenceError::Storage)?
    {
        return Ok(None);
    }
    Ok(target)
}

pub(crate) fn requested(call: &EffectCall) -> bool {
    matches!(
        call.arguments.get("disposition").and_then(Value::as_str),
        Some("AMEND_CURRENT" | "AMEND_QUEUED")
    )
}

pub(crate) struct Actor {
    pub agent: i32,
    pub user: i32,
    pub connection: i32,
    pub room: Uuid,
    pub round: Uuid,
}

impl Actor {
    async fn result(&self, tx: &mut Tx<'_>, id: Uuid) -> Result<Value, InferenceError> {
        let args = Map::from_iter([("work_id".to_string(), json!(id))]);
        let raw =
            conversation::read(tx, self.agent, self.connection, self.room, false, &args).await?;
        serde_json::from_str(raw.as_str().ok_or(InferenceError::Storage)?)
            .map_err(|_| InferenceError::Storage)
    }

    pub(crate) async fn apply(
        &self,
        tx: &mut Tx<'_>,
        call: &EffectCall,
        reads: &[ToolReceipt],
    ) -> Result<Value, InferenceError> {
        let req = Change::from_call(call)?;
        let Some(id) = req.target() else {
            return Ok(req.conflict("incomplete_amendment_target"));
        };
        let Some(mut work) = target(tx, id, self.agent, self.user, self.room, self.round).await? else {
            return Ok(req.conflict("amendment_target_unavailable"));
        };
        let action = req.key();
        let existing:Option<(Uuid,String,String)>=sqlx::query_as("SELECT id,to_jsonb(applied_at)#>>'{}',disposition FROM public.work_amendments
            WHERE work_id=$1 AND idempotency_key=$2 AND disposition IN ('AMEND_QUEUED','AMEND_CURRENT') AND applied_at IS NOT NULL FOR SHARE")
            .bind(id).bind(&action).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
        let created = existing.is_none();
        let (amendment, at, disposition) = if let Some(row) = existing {
            row
        } else {
            // The caller may already hold a revision from the current conversation.
            // Never replace an explicitly stale one with a more recent read.
            let expected = req
                .expected_revision
                .or_else(|| conversation::observed_revision(reads, id));
            let Some(revision) = expected.filter(|n| *n > 0) else {
                return Ok(req.conflict("incomplete_amendment_target"));
            };
            if work.revision != revision {
                return Ok(req.conflict("amendment_revision_changed"));
            }
            if !work.eligible {
                return Ok(req.conflict("amendment_no_longer_safe"));
            }
            let reason = req
                .reason
                .as_deref()
                .map(str::trim)
                .filter(|v| !v.is_empty())
                .map(str::to_owned);
            let disposition = if work.paused {
                "AMEND_CURRENT"
            } else {
                "AMEND_QUEUED"
            };
            let amendment = Uuid::new_v4();
            let at:Option<String>=sqlx::query_scalar("INSERT INTO public.work_amendments
                (id,work_id,source_kind,source_id,idempotency_key,disposition,instruction,reason,created_at,applied_at)
                VALUES($1,$2,'conversation_round',$3,$4,$7,$5,$6,clock_timestamp(),clock_timestamp())
                ON CONFLICT(idempotency_key) DO NOTHING RETURNING to_jsonb(applied_at)#>>'{}'")
                .bind(amendment).bind(id).bind(format!("text:{}",self.round)).bind(action.clone())
                .bind(&req.objective).bind(reason).bind(disposition).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
            let Some(at) = at else {
                return Ok(req.conflict("amendment_no_longer_safe"));
            };
            let row = Amendment {
                instruction: req.objective,
                idempotency_key: action,
                at: at.clone(),
            };
            row.append(id, &mut work.objective, &mut work.data, &mut String::new())?;
            let saved=sqlx::query("UPDATE public.work SET objective=$2,data=$3,feedback=NULL,last_error=NULL,
                revision=revision+1,updated_at=clock_timestamp(),updated_by=$4 WHERE id=$1 AND revision=$5")
                .bind(id).bind(work.objective).bind(work.data).bind(self.user).bind(revision)
                .execute(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
            if saved.rows_affected() != 1 {
                return Err(InferenceError::Forbidden);
            }
            crate::core::websocket::notify(tx, "task.update", None, json!({"id":id}))
                .await
                .map_err(|_| InferenceError::Storage)?;
            (amendment, at, disposition.to_owned())
        };
        let mut result = self.result(tx, id).await?;
        result["created"] = json!(false);
        result["amended"] = json!(created);
        result["action"] = json!(disposition);
        result["requested_action"] = json!(req.disposition);
        result["amendment_id"] = json!(amendment);
        result["interrupted"] = json!(false);
        result["deferred"] = json!(false);
        result["applied_at"] = json!(at);
        Ok(Value::String(result.to_string()))
    }

    pub(crate) async fn verify(
        &self,
        tx: &mut Tx<'_>,
        call: &EffectCall,
        result: &Value,
    ) -> Result<(), InferenceError> {
        let denied = InferenceError::Forbidden;
        let req = Change::from_call(call)?;
        let saved: Value =
            serde_json::from_str(result.as_str().ok_or(denied)?).map_err(|_| denied)?;
        if saved["action"] == "CONFLICT" {
            return Ok(());
        }
        let id = req.target().ok_or(denied)?;
        target(tx, id, self.agent, self.user, self.room, self.round)
            .await?
            .ok_or(denied)?;
        let found:Option<Uuid>=sqlx::query_scalar("SELECT id FROM public.work_amendments
            WHERE work_id=$1 AND idempotency_key=$2 AND instruction=$3 AND disposition=$4 AND disposition IN ('AMEND_QUEUED','AMEND_CURRENT') AND applied_at IS NOT NULL FOR SHARE")
            .bind(id).bind(req.key()).bind(req.objective).bind(saved["action"].as_str().ok_or(denied)?).fetch_optional(&mut **tx).await.map_err(|_|InferenceError::Storage)?;
        if saved["id"] != json!(id) || saved["amendment_id"] != json!(found.ok_or(denied)?) {
            return Err(denied);
        }
        Ok(())
    }
}
