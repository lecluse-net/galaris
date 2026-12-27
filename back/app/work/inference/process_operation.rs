//! Context for a single tool requested by an isolated Process activity.
//! The run row, occurrence and attempt are always locked together. No
//! model credentials or independent scheduler lease are issued here.
use super::{
    DateTime, InferenceError, Postgres, Transaction, Utc, Uuid, WorkAuthority, WorkClaim,
    WorkDriver, json,
};
use crate::app::harness::checkpoint::effects::EffectCall;

const WORKER: &str = "rust-process-operation";
const DENIED: InferenceError = InferenceError::Forbidden;
const STORAGE: InferenceError = InferenceError::Storage;
type Tx<'a> = Transaction<'a, Postgres>;

pub(crate) fn scoped(claim: &WorkClaim) -> bool {
    claim.model_id == 0 && claim.model_code == WORKER && claim.driver == WorkDriver::Internal
}

pub(crate) struct Operation<'a> {
    pub run: Uuid,
    pub node: Uuid,
    pub call: Uuid,
    pub agent: i32,
    pub requester: i32,
    pub role: Option<i32>,
    pub name: &'a str,
}

impl Operation<'_> {
    pub fn id(&self) -> Uuid {
        Uuid::new_v5(&self.node, self.call.as_bytes())
    }

    pub async fn admit(&self, tx: &mut Tx<'_>) -> Result<(WorkClaim, Uuid), InferenceError> {
        let id = self.id();
        let attempt = Uuid::new_v5(&id, b"attempt");
        let run_id = Uuid::new_v5(&id, b"run");
        let data = json!({"workflow_operation":true,"process_run_id":self.run,
            "process_node_run_id":self.node,"operation":self.name,"call_id":self.call});
        let receipt = json!({"operation":data,"native_chat_work_role_id":self.role});
        let token = Uuid::new_v4();
        let created=sqlx::query("INSERT INTO work(id,label,status,ai,cost,agent_id,requester_agent_id,requester_user_id,
            lease_token,lease_owner,data,attempt_count,source_work_id)
            SELECT $1,$2,'EXEC',false,0,$3,r.launcher_agent_id,$4,$5,$6,$7,1,r.work_id
            FROM process_runs r WHERE r.id=$8 AND r.requester_user_id=$4 AND r.status='running'
            AND r.deleted_at IS NULL ON CONFLICT(id) DO NOTHING")
            .bind(id).bind(super::super::scheduled_admission::scheduled_label(self.name)).bind(self.agent)
            .bind(self.requester).bind(token).bind(WORKER).bind(&data).bind(self.run)
            .execute(&mut **tx).await.map_err(|_|STORAGE)?.rows_affected();
        if created == 1 {
            sqlx::query("INSERT INTO work_attempts(id,work_id,attempt_number,phase,status,worker_id,lease_token,data)
                VALUES($1,$2,1,'EXEC','CLAIMED',$3,$4,$5)")
                .bind(attempt).bind(id).bind(WORKER).bind(token).bind(receipt)
                .execute(&mut **tx).await.map_err(|_|STORAGE)?;
            super::super::control::publish(tx, id)
                .await
                .map_err(|_| STORAGE)?;
        }
        let claim = WorkClaim {
            work_id: id,
            attempt_id: attempt,
            run_id,
            agent_id: self.agent,
            model_id: 0,
            model_code: WORKER.to_owned(),
            reasoning_effort: None,
            executor_profile_effort: None,
            request_limit: None,
            driver: WorkDriver::Internal,
        };
        let active = authorize(tx, &claim).await?;
        Ok((claim, active.lease_token))
    }
}

pub(crate) async fn authorize(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
) -> Result<WorkAuthority, InferenceError> {
    if !scoped(claim)
        || claim.run_id != Uuid::new_v5(&claim.work_id, b"run")
        || claim.attempt_id != Uuid::new_v5(&claim.work_id, b"attempt")
    {
        return Err(DENIED);
    }
    let (owner,role,lease,node,call):(i32,Option<i32>,Uuid,Uuid,Uuid)=sqlx::query_as(
        "SELECT w.requester_user_id,(a.data->>'native_chat_work_role_id')::integer,
                a.lease_token,n.id,(w.data->>'call_id')::uuid
         FROM work w JOIN work_attempts a ON a.work_id=w.id AND a.lease_token=w.lease_token
         JOIN process_runs r ON to_jsonb(r.id)=w.data->'process_run_id'
         JOIN process_node_runs n ON n.run_id=r.id AND to_jsonb(n.id)=w.data->'process_node_run_id'
         WHERE w.id=$1 AND a.id=$2 AND w.agent_id=$3 AND w.lease_owner=$4 AND a.worker_id=$4
         AND NOT w.ai AND NOT w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
         AND w.status='EXEC' AND a.status='CLAIMED' AND a.finished_at IS NULL
         AND a.data->'operation' <@ w.data AND w.data->'workflow_operation'='true'
         AND w.requester_agent_id=r.launcher_agent_id AND w.requester_user_id=r.requester_user_id
         AND w.source_work_id IS NOT DISTINCT FROM r.work_id AND r.deleted_at IS NULL AND r.status='running'
         AND n.status='ready' AND n.started_at IS NOT NULL AND n.finished_at IS NULL
         AND r.engine_metadata#>'{native,python,id}'=to_jsonb(n.id)
         AND r.engine_metadata#>'{native,python,broker,call,id}'=w.data->'call_id'
         AND r.engine_metadata#>>'{native,python,stop}' IS NULL AND r.engine_metadata#>>'{native,python,stopped}' IS NULL
         AND r.engine_metadata#>'{native,python,broker,reply}' IS NULL FOR UPDATE OF r,n,w,a")
        .bind(claim.work_id).bind(claim.attempt_id).bind(claim.agent_id).bind(WORKER)
        .fetch_optional(&mut **tx).await.map_err(|_|STORAGE)?.ok_or(DENIED)?;
    if Uuid::new_v5(&node, call.as_bytes()) != claim.work_id
        || crate::app::agent::lock_active_manager(tx, claim.agent_id)
            .await
            .map_err(|_| STORAGE)?
            != Some(owner)
        || !crate::core::authorize::lock_any(tx, owner, role, &["WORK_EDIT"])
            .await
            .map_err(|_| STORAGE)?
    {
        return Err(DENIED);
    }
    Ok(WorkAuthority {
        requester_user_id: Some(owner),
        agent_manager: owner,
        messenger_connection_id: None,
        has_checkpoint: false,
        recovery_requested: false,
        lease_token: lease,
        // A Process transition is fenced by these row locks until commit.
        // Each continuation reacquires the exact claim and all grants.
        lease_until: DateTime::<Utc>::MAX_UTC,
        request_limit: None,
        correlation_ref: claim.run_id.to_string(),
        phase_inference_id: None,
        planning_limits: None,
        text_only: false,
        leaf: None,
        process_activity: false,
        goal_review: false,
    })
}

pub(crate) async fn check_call(
    tx: &mut Tx<'_>,
    claim: &WorkClaim,
    call: &EffectCall,
) -> Result<(), InferenceError> {
    if call.turn_id != claim.run_id || call.operation_id != claim.work_id {
        return Err(DENIED);
    }
    sqlx::query(
        "SELECT w.id FROM work w JOIN process_runs r ON r.id=(w.data->>'process_run_id')::uuid
        WHERE w.id=$1 AND w.data->>'operation'=$2 AND w.data->>'call_id'=$3
        AND r.engine_metadata#>'{native,python,broker,call,arguments}'=$4",
    )
    .bind(claim.work_id)
    .bind(&call.tool_name)
    .bind(&call.tool_call_id)
    .bind(sqlx::types::Json(&call.arguments))
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| STORAGE)?
    .ok_or(DENIED)?;
    Ok(())
}

/// A Process has no model checkpoint. Keep the same signed proposal as
/// other tools, encrypted on the existing attempt until its owner answers.
#[derive(serde::Serialize, serde::Deserialize)]
struct Pending {
    claim: WorkClaim,
    token: Uuid,
    request: Uuid,
    binding: crate::app::mcp::native::Binding,
    call: EffectCall,
}

pub(crate) async fn park(
    tx: &mut Tx<'_>,
    encryption: &crate::core::params::crypto::Encryption,
    claim: &WorkClaim,
    token: Uuid,
    request: Uuid,
    binding: &crate::app::mcp::native::Binding,
    call: &EffectCall,
) -> Result<(), InferenceError> {
    let sealed = encryption.encrypt(
        &serde_json::to_string(&Pending {
            claim: claim.clone(),
            token,
            request,
            binding: binding.clone(),
            call: call.clone(),
        })
        .map_err(|_| STORAGE)?,
    );
    let changed = sqlx::query(
        "UPDATE public.work_attempts SET data=data||jsonb_build_object(
            'workflow_approval',jsonb_build_object('id',$4::uuid,'record',$5::text))
         WHERE id=$1 AND work_id=$2 AND worker_id=$3 AND lease_token=$6
           AND status='CLAIMED' AND finished_at IS NULL AND NOT data ? 'workflow_approval'",
    )
    .bind(claim.attempt_id)
    .bind(claim.work_id)
    .bind(WORKER)
    .bind(request)
    .bind(sealed)
    .bind(token)
    .execute(&mut **tx)
    .await
    .map_err(|_| STORAGE)?;
    if changed.rows_affected() != 1 {
        return Err(DENIED);
    }
    Ok(())
}

pub(crate) async fn parked(
    tx: &mut Tx<'_>,
    encryption: &crate::core::params::crypto::Encryption,
    work: Uuid,
    request: Uuid,
) -> Result<Option<(WorkClaim, i32, crate::app::mcp::native::Binding, EffectCall)>, InferenceError>
{
    let Some(record) = sqlx::query_scalar::<_, String>(
        "SELECT a.data#>>'{workflow_approval,record}' FROM public.work_attempts a
         JOIN public.work w ON w.id=a.work_id AND w.lease_token=a.lease_token
         JOIN public.process_runs r ON to_jsonb(r.id)=w.data->'process_run_id'
         WHERE a.work_id=$1 AND a.worker_id=$2 AND a.status='CLAIMED'
           AND a.data#>'{workflow_approval,id}'=to_jsonb($3::uuid)
           AND r.engine_metadata#>'{native,python,broker,approval}'=to_jsonb($3::uuid)
           AND r.engine_metadata#>'{native,python,broker,work}'=to_jsonb(w.id)",
    )
    .bind(work)
    .bind(WORKER)
    .bind(request)
    .fetch_optional(&mut **tx)
    .await
    .map_err(|_| STORAGE)?
    else {
        return Ok(None);
    };
    let pending: Pending = serde_json::from_str(&encryption.decrypt(&record).map_err(|_| STORAGE)?)
        .map_err(|_| STORAGE)?;
    if pending.claim.work_id != work || pending.request != request {
        return Err(DENIED);
    }
    let active = authorize(tx, &pending.claim).await?;
    if active.lease_token != pending.token {
        return Err(DENIED);
    }
    check_call(tx, &pending.claim, &pending.call).await?;
    Ok(Some((
        pending.claim,
        active.requester_user_id.ok_or(DENIED)?,
        pending.binding,
        pending.call,
    )))
}

pub(crate) async fn close(
    tx: &mut Tx<'_>,
    run: Uuid,
    id: Uuid,
    completed: bool,
) -> Result<(), sqlx::Error> {
    let Some(token)=sqlx::query_scalar::<_,Uuid>("SELECT lease_token FROM work
        WHERE id=$1 AND lease_owner=$2 AND data->'workflow_operation'='true' AND data->'process_run_id'=to_jsonb($3::uuid)
          AND status='EXEC' AND lease_token IS NOT NULL FOR UPDATE")
        .bind(id).bind(WORKER).bind(run).fetch_optional(&mut **tx).await? else{return Ok(())};
    crate::app::mcp::native::invalidate_work(tx, id)
        .await
        .map_err(|_| sqlx::Error::Protocol("Could not close Process approval".into()))?;
    let status = if completed { "SUCCESS" } else { "ERROR" };
    let reason = (!completed).then_some("The Process operation did not complete");
    sqlx::query("UPDATE work_attempts SET status=$2,finished_at=clock_timestamp(),error=$3,data=data-'workflow_approval'
        WHERE work_id=$1 AND lease_token=$4 AND status='CLAIMED'")
        .bind(id).bind(status).bind(reason).bind(token).execute(&mut **tx).await?;
    sqlx::query(
        "UPDATE work SET status=$2::text::workstatus,lease_owner=NULL,lease_token=NULL,
        last_error=$3,updated_at=clock_timestamp(),revision=revision+1 WHERE id=$1",
    )
    .bind(id)
    .bind(status)
    .bind(reason)
    .execute(&mut **tx)
    .await?;
    super::super::control::publish(tx, id).await
}
