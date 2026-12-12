//! The managed gateway authenticates the grant before this port. Keep each
//! effect and its encrypted, account-bound receipt in a single transaction.
use super::*;
use crate::{
    app::{
        services::native_capabilities as caps,
        work::{inference::tool_effects, native_text::WORKER},
    },
    core::params::crypto::Encryption,
};
use sqlx::Acquire;

fn storage(_: sqlx::Error) -> InferenceError {
    InferenceError::Storage
}

pub(crate) struct Permit {
    control: Option<caps::WorkControl>,
    agent: i32,
    requester: i32,
    work: Uuid,
    connection: i32,
    attempt: Uuid,
    grant: Uuid,
    lease: Uuid,
}

pub(crate) async fn authorize(
    tx: &mut Tx<'_>,
    agent: i32,
    (work, requester): (Uuid, i32),
    control: Option<caps::WorkControl>,
) -> Result<Permit, InferenceError> {
    let (_, connection) = caps::work_progress_access(tx, agent, control.is_some()).await?;
    if let Some(op) = control {
        if caps::work_tool_access(tx, agent, op.tool()).await?.1 != connection
            || !crate::core::authorize::lock_any(tx, requester, None, &["WORK_EDIT"])
                .await
                .map_err(storage)?
        {
            return Err(InferenceError::Forbidden);
        }
    }
    if tool_effects::personal_reader(tx, agent, work)
        .await
        .map_err(storage)?
        != Some(requester)
    {
        return Err(InferenceError::Forbidden);
    }
    let (attempt,grant,lease):(Uuid,Uuid,Uuid)=sqlx::query_as(
        "SELECT a.id,(a.data->>'native_runtime_grant')::uuid,w.lease_token
         FROM public.work w JOIN public.work_attempts a ON a.work_id=w.id AND a.lease_token=w.lease_token
         WHERE w.id=$1 AND w.agent_id=$2 AND w.requester_user_id=$3 AND w.lease_owner=$4
           AND w.status='EXEC' AND NOT w.cancel_requested AND NOT w.paused AND w.deleted_at IS NULL
           AND w.lease_expires_at>clock_timestamp() AND a.attempt_number=w.attempt_count
           AND a.status='CLAIMED' AND a.worker_id=$4 AND a.finished_at IS NULL
           AND a.data ?& ARRAY['native_external','external_sent','native_runtime_grant']
           AND pg_input_is_valid(a.data->>'native_runtime_grant','uuid')
         FOR SHARE OF w,a")
        .bind(work).bind(agent).bind(requester).bind(WORKER).fetch_optional(&mut **tx).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
    Ok(Permit {
        control,
        agent,
        requester,
        work,
        connection,
        attempt,
        grant,
        lease,
    })
}

impl Permit {
    pub(crate) async fn apply(
        self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        operation: Option<Uuid>,
        mut args: Map<String, Value>,
    ) -> Result<Value, InferenceError> {
        if self.control.is_some() && operation.is_none() {
            return Err(InferenceError::InvalidRequest(
                "An operation ID is required.",
            ));
        }
        if self.control.is_none() && args.get("merge") == Some(&Value::Bool(false)) {
            args.remove("merge");
        }
        let mut effect = tx.begin().await.map_err(storage)?;
        let params = serde_json::to_string(&args).map_err(|_| InferenceError::Storage)?;
        if params.len() > 65536 {
            return Err(InferenceError::InvalidRequest("Invalid work update."));
        }
        let signed =
            |body: &str| hex::encode(key.authenticate(b"galaris-work-update/v1:", body.as_bytes()));
        let intent = operation
            .map(|id| id.to_string())
            .unwrap_or_else(|| signed(&params));
        let id = signed(&format!("{}:{intent}", self.work));
        let proof = signed(
            &json!([
                self.control
                    .map_or(caps::WORK_UPDATE.name, |op| op.tool().name),
                self.agent,
                self.requester,
                self.work,
                self.connection,
                self.grant,
                self.attempt,
                id,
                args
            ])
            .to_string(),
        );
        // Fail closed on competing writers instead of upgrading two shared
        // locks and waiting for the other HTTP request to release its grant.
        let saved=sqlx::query_scalar::<_,Value>(
            "SELECT COALESCE(a.data->'native_mutations','{}'::jsonb)
             FROM public.work_attempts a JOIN public.work w ON w.id=a.work_id
             WHERE a.id=$1 AND a.lease_token=$2 AND w.lease_token=$2 AND w.lease_expires_at>clock_timestamp()
               AND NOT EXISTS(SELECT FROM public.work_attempts prior WHERE prior.work_id=w.id AND prior.id<>a.id
                              AND (prior.data->'native_mutations') ? $3)
             FOR NO KEY UPDATE OF w,a SKIP LOCKED")
             .bind(self.attempt).bind(self.lease).bind(&id).fetch_optional(&mut *effect).await.map_err(storage)?.ok_or(InferenceError::Forbidden)?;
        let entries = saved.as_object().ok_or(InferenceError::Forbidden)?;
        let control = match self.control {
            Some(op) => Some((
                op,
                control::ExternalTarget::lock(
                    &mut effect,
                    self.agent,
                    self.requester,
                    self.work,
                    op,
                    Value::Object(args.clone()),
                )
                .await?,
            )),
            None => None,
        };
        if let Some(record) = entries.get(&id) {
            let text = key
                .decrypt(record.as_str().ok_or(InferenceError::Forbidden)?)
                .map_err(|_| InferenceError::Forbidden)?;
            let (expected, value): (String, Value) =
                serde_json::from_str(&text).map_err(|_| InferenceError::Forbidden)?;
            if expected != proof {
                return Err(InferenceError::Forbidden);
            }
            effect.commit().await.map_err(storage)?;
            return Ok(value);
        }
        if entries.len() >= 128 {
            return Err(InferenceError::Forbidden);
        }
        let receipt = match control {
            Some((op, target)) => {
                target
                    .apply(&mut effect, self.agent, self.requester, op)
                    .await?
            }
            None => update_locked(&mut effect, self.work, self.lease, args).await?,
        };
        let text =
            serde_json::to_string(&(proof, &receipt)).map_err(|_| InferenceError::Storage)?;
        if text.len() > 131072 {
            return Err(InferenceError::Forbidden);
        }
        sqlx::query("UPDATE public.work_attempts SET data=jsonb_set(data,'{native_mutations}',
            COALESCE(data->'native_mutations','{}'::jsonb)||jsonb_build_object($2::text,$3::text)) WHERE id=$1")
            .bind(self.attempt).bind(id).bind(key.encrypt(&text)).execute(&mut *effect).await.map_err(storage)?;
        effect.commit().await.map_err(storage)?;
        Ok(receipt)
    }
}
