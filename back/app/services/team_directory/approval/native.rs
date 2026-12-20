//! Native proposals share the Services owner lock and open-request quotas.
//! The caller supplies the authenticated context, fingerprints and sealed
//! receipt from the worker transaction. None are retained between calls.
use super::{InferenceError, OPEN, Tx, Uuid, storage};

pub(crate) struct Target<'a> {
    pub(crate) operation: Uuid,
    pub(crate) agent: i32,
    pub(crate) service: Option<i32>,
    pub(crate) connection: Option<i32>,
    pub(crate) name: &'a str,
}

pub(crate) struct Proposal {
    pub(crate) operation_key: String,
    pub(crate) owner: i32,
    pub(crate) version: i32,
    pub(crate) context: String,
    pub(crate) fingerprint: String,
    pub(crate) configuration: String,
    pub(crate) source: &'static str,
    pub(crate) preview: String,
}

/// Acquire this lock before the shared agent lock in the worker's admission.
pub(crate) async fn lock_owner(tx: &mut Tx<'_>, agent: i32) -> Result<(i32, i32), InferenceError> {
    let owner = super::lock_owner(tx, agent).await?;
    Ok((owner.user_id, owner.authorization_version))
}

impl Target<'_> {
    pub(crate) async fn request(
        &self,
        tx: &mut Tx<'_>,
        proposal: Proposal,
    ) -> Result<(), InferenceError> {
        let inserted = sqlx::query(
            "INSERT INTO public.service_action_authorizations(id,operation_key,agent_id,approver_user_id,
                service_id,connection_id,source,capability_kind,capability_name,runtime,context_key,
                fingerprint,configuration_fingerprint,policy_source,mode,status,policy_version,
                preview,notification_due_at,expires_at)
             SELECT $1,$2,$3,$4,$5,$6,'mcp','tool',$7,'internal',$8,$9,$10,$11,'ask','pending',$12,
                $13,clock_timestamp(),clock_timestamp()+interval '5 minutes'
             WHERE (SELECT count(*) FROM public.service_action_authorizations WHERE agent_id=$3 AND status=ANY($14))<50
               AND (SELECT count(*) FROM public.service_action_authorizations WHERE approver_user_id=$4 AND status=ANY($14))<200",
        )
        .bind(self.operation)
        .bind(proposal.operation_key)
        .bind(self.agent)
        .bind(proposal.owner)
        .bind(self.service.ok_or(InferenceError::Forbidden)?)
        .bind(self.connection.ok_or(InferenceError::Forbidden)?)
        .bind(self.name)
        .bind(proposal.context)
        .bind(proposal.fingerprint)
        .bind(proposal.configuration)
        .bind(proposal.source)
        .bind(proposal.version)
        .bind(proposal.preview)
        .bind(OPEN)
        .execute(&mut **tx)
        .await
        .map_err(storage)?;
        if inserted.rows_affected() != 1 {
            return Err(InferenceError::BudgetExhausted);
        }
        crate::app::services::authorization_read::notifications::requested(tx)
            .await
            .map_err(storage)
    }

    pub(crate) async fn lock_approved(
        &self,
        tx: &mut Tx<'_>,
        context: String,
        fingerprint: String,
    ) -> Result<bool, InferenceError> {
        let approved = sqlx::query_scalar::<_, bool>(
            "SELECT true FROM public.service_action_authorizations r JOIN public.agents a ON a.id=r.agent_id
             WHERE r.id=$1 AND r.fingerprint=$2 AND r.status='approved'
               AND r.decision_source='human' AND r.decided_at IS NOT NULL AND r.claimed_at IS NULL
               AND r.expires_at>clock_timestamp() AND r.agent_id=$3
               AND a.authorization_version=r.policy_version AND a.user_id=r.approver_user_id
               AND r.connection_id=$4 AND r.service_id=$5 AND r.capability_name=$6 AND r.context_key=$7
               FOR UPDATE OF r",
        )
        .bind(self.operation)
        .bind(fingerprint)
        .bind(self.agent)
        .bind(self.connection)
        .bind(self.service)
        .bind(self.name)
        .bind(context)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?;
        Ok(approved.is_some())
    }

    pub(crate) async fn remembered_grant(
        &self,
        tx: &mut Tx<'_>,
        context: String,
    ) -> Result<bool, InferenceError> {
        sqlx::query_scalar(
            "SELECT EXISTS(SELECT FROM public.service_action_authorizations WHERE id=$1 AND context_key=$2
             AND connection_id=$3 AND service_id=$4 AND agent_id=$5 AND capability_name=$6
             AND policy_source='connection' AND mode='enabled' AND decision_source='human'
             AND status IN ('approved','completed','failed'))",
        )
        .bind(self.operation)
        .bind(context)
        .bind(self.connection)
        .bind(self.service)
        .bind(self.agent)
        .bind(self.name)
        .fetch_one(&mut **tx)
        .await
        .map_err(storage)
    }

    pub(crate) async fn lock_receipt(
        &self,
        tx: &mut Tx<'_>,
        fingerprint: String,
    ) -> Result<(String, Option<String>), InferenceError> {
        sqlx::query_as(
            "SELECT status,encrypted_receipt FROM public.service_action_authorizations
             WHERE id=$1 AND fingerprint=$2 AND agent_id=$3 AND capability_name=$4 AND connection_id=$5
               AND service_id=$6 AND context_key LIKE ANY(ARRAY['conversation:%','native-work:%','native-deep:%']) FOR SHARE",
        )
        .bind(self.operation)
        .bind(fingerprint)
        .bind(self.agent)
        .bind(self.name)
        .bind(self.connection)
        .bind(self.service)
        .fetch_optional(&mut **tx)
        .await
        .map_err(storage)?
        .ok_or(InferenceError::Forbidden)
    }
}

pub(crate) async fn remembered_refusal(
    tx: &mut Tx<'_>,
    operation: Uuid,
    context: String,
    fingerprint: String,
) -> Result<bool, InferenceError> {
    sqlx::query_scalar(
        "SELECT EXISTS(SELECT FROM public.service_action_authorizations WHERE id=$1 AND context_key=$2
         AND fingerprint=$3 AND mode='disabled' AND status='denied' AND decision_source='human')",
    )
    .bind(operation)
    .bind(context)
    .bind(fingerprint)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)
}

pub(crate) async fn finish(
    tx: &mut Tx<'_>,
    operation: Uuid,
    completed: bool,
    receipt: String,
) -> Result<(), InferenceError> {
    sqlx::query(
        "UPDATE public.service_action_authorizations SET status=$2,claimed_at=clock_timestamp(),
         finished_at=clock_timestamp(),encrypted_receipt=$3
         WHERE id=$1 AND status='approved' AND claimed_at IS NULL RETURNING id",
    )
    .bind(operation)
    .bind(if completed { "completed" } else { "failed" })
    .bind(receipt)
    .fetch_one(&mut **tx)
    .await
    .map_err(storage)?;
    Ok(())
}
