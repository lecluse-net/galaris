//! One-action journal. Authentication and the owning context stay locked
//! by the caller through proposal, claim, status and receipt processing.
use super::{
    Action, ApiError, Encryption, Receipt, Scope, StatusCode, Tx, Uuid, Value, forbidden, json,
    missing,
};
use crate::app::services::{
    authorization_read::notifications, team_directory::approval::lock_quota,
};

#[derive(sqlx::FromRow)]
pub(super) struct Stored {
    pub(super) id: Uuid,
    pub(super) status: String,
    pub(super) operation_key: String,
    pub(super) fingerprint: String,
    pub(super) configuration_fingerprint: String,
    pub(super) capability_name: String,
    pub(super) encrypted_arguments: Option<String>,
    pub(super) ready: bool,
    pub(super) runtime_permission_id: Option<Uuid>,
}

pub(super) async fn find(
    tx: &mut Tx<'_>,
    scope: &Scope,
    id: Option<Uuid>,
    op: Option<&str>,
    review: bool,
) -> Result<Option<Stored>, sqlx::Error> {
    sqlx::query_as("SELECT r.id,r.status,r.operation_key,r.fingerprint,r.configuration_fingerprint,r.capability_name,
 CASE WHEN $8 THEN r.encrypted_arguments END AS encrypted_arguments,r.runtime_permission_id,
 (r.context_key NOT LIKE 'work:%' OR EXISTS(
    SELECT FROM public.work_attempts a JOIN public.work_attempts prior ON prior.work_id=a.work_id
    WHERE a.id=g.attempt_key AND a.status='CLAIMED' AND prior.attempt_number<a.attempt_number
      AND prior.status='WAITING_APPROVAL' AND prior.data->'native_runtime_grant'=to_jsonb(g.id)
      AND prior.data->'native_runtime_wait' ? r.id::text)) AS ready
 FROM public.service_action_authorizations r JOIN public.runtime_run_grants g ON g.id=r.runtime_grant_id
 WHERE r.agent_id=$1 AND r.runtime_grant_id=$2 AND r.runtime_grant_ref=$2::uuid::text AND r.context_key=$3
 AND r.policy_version=$4 AND r.approver_user_id=$5 AND r.runtime='openai_messages' AND r.source='runtime' AND r.capability_kind='tool'
 AND r.mode='ask' AND r.policy_source='software' AND r.service_id IS NULL AND r.connection_id IS NULL
 AND (r.id=$6 OR r.operation_key=$7) FOR UPDATE OF r")
 .bind(scope.assignment.agent_id).bind(scope.id).bind(&scope.context_key).bind(scope.assignment.version).bind(scope.assignment.owner).bind(id).bind(op).bind(review).fetch_optional(&mut **tx).await
}
impl Stored {
    pub(super) fn public_status(&self) -> &str {
        if !self.ready
            && matches!(
                self.status.as_str(),
                "approved" | "denied" | "invalidated" | "expired"
            )
        {
            "pending"
        } else {
            &self.status
        }
    }
}

#[cfg(test)]
pub(super) async fn journal_status(
    tx: &mut Tx<'_>,
    scope: &Scope,
    id: Uuid,
) -> Result<Option<String>, sqlx::Error> {
    sqlx::query_scalar(
        "SELECT CASE WHEN g.context_key LIKE 'work:%'
         AND (r.runtime_grant_id IS NULL OR r.status IN ('approved','denied','expired','invalidated'))
         AND NOT EXISTS (
            SELECT FROM public.work w JOIN public.work_attempts t ON t.work_id=w.id
            WHERE 'work:'||w.id::text=g.context_key AND t.id=g.attempt_key AND w.agent_id=g.agent_id
            AND w.status='EXEC' AND NOT w.paused AND NOT w.cancel_requested AND w.deleted_at IS NULL
            AND t.lease_token=w.lease_token AND w.lease_expires_at>clock_timestamp()
            AND t.status='CLAIMED' AND t.finished_at IS NULL
            AND w.lease_owner IS DISTINCT FROM 'rust-task-text' AND t.worker_id IS DISTINCT FROM 'rust-task-text'
            AND t.started_at >= COALESCE(CASE WHEN r.runtime_grant_id IS NULL THEN coalesce(r.decided_at,r.created_at)
              ELSE coalesce(r.finished_at,CASE WHEN r.decision_source='human' THEN r.decided_at END) END,
              '-infinity'::timestamptz)
         ) THEN 'pending' ELSE r.status END
         FROM public.service_action_authorizations r JOIN public.runtime_run_grants g ON g.agent_id=r.agent_id
         WHERE r.id=$1 AND g.id=$2 AND (
           (r.runtime_grant_id=g.id AND r.context_key=g.context_key)
           OR (r.runtime_grant_ref IS NULL AND r.runtime_grant_id IS NULL AND r.source='mcp'
            AND EXISTS(SELECT FROM public.mail_inbound_receipts m WHERE m.agent_id=g.agent_id
                AND m.authorization_id=r.id AND 'mail-inbound:'||m.id::text=r.context_key
                AND m.waiting_contexts @> jsonb_build_array(g.context_key))))"
    ).bind(id).bind(scope.id).fetch_optional(&mut **tx).await
}

#[derive(Clone, Copy, PartialEq)]
pub(super) enum Protocol {
    Native,
    #[cfg(test)]
    Journal,
}

impl Protocol {
    fn is_journal(self) -> bool {
        match self {
            Self::Native => false,
            #[cfg(test)]
            Self::Journal => true,
        }
    }
}

impl Receipt {
    pub(super) async fn record(
        self,
        tx: &mut Tx<'_>,
        key: &Encryption,
        scope: &Scope,
        protocol: Protocol,
    ) -> Result<(), ApiError> {
        let data = json!(self.receipt).to_string();
        let encrypted = (data.len() <= super::LIMIT).then(|| key.encrypt(&data));
        // A repeated terminal receipt is acknowledged without rewriting it.
        // A deferred effect cannot be completed by the remote runtime.
        let present: bool = sqlx::query_scalar(
            "WITH target AS MATERIALIZED (
                SELECT id FROM public.service_action_authorizations
                WHERE id=$1 AND agent_id=$2 AND runtime_grant_id=$3 AND runtime='openai_messages'
                  AND context_key=$4 AND source='runtime'
                  AND ($7 OR (runtime_grant_ref=$3::uuid::text AND policy_version=$8
                    AND approver_user_id=$9 AND capability_kind='tool' AND mode='ask'
                    AND policy_source='software' AND service_id IS NULL AND connection_id IS NULL))
                FOR UPDATE
             ), recorded AS (
                UPDATE public.service_action_authorizations
                SET status=$5,finished_at=clock_timestamp(),
                    encrypted_receipt=CASE WHEN $7 THEN coalesce($6,encrypted_receipt) ELSE $6 END,
                    encrypted_arguments=CASE WHEN $5='outcome_unknown' THEN encrypted_arguments END
                WHERE id IN (SELECT id FROM target) AND NOT ($7 AND dispatch_expected AND $5='completed')
                  AND (status='executing' OR (status='outcome_unknown' AND $5 IN ('completed','failed')))
             )
             SELECT EXISTS(SELECT FROM target)",
        )
        .bind(self.request_id)
        .bind(scope.assignment.agent_id)
        .bind(scope.id)
        .bind(&scope.context_key)
        .bind(self.outcome)
        .bind(encrypted)
        .bind(protocol.is_journal())
        .bind(scope.assignment.version)
        .bind(scope.assignment.owner)
        .fetch_one(&mut **tx)
        .await?;
        present.then_some(()).ok_or_else(missing)
    }
}

/// Fingerprints differ between the native and older journal protocols.
/// Both share the same live policy, quotas and durable insertion contract.
pub(super) struct Proposal<'a> {
    pub(super) scope: &'a Scope,
    pub(super) action: &'a Action,
    pub(super) operation: String,
    pub(super) signature: String,
    pub(super) configuration: String,
    pub(super) permission: Option<Uuid>,
    digest: String,
}

impl<'a> Proposal<'a> {
    pub(super) async fn prepare(
        tx: &mut Tx<'_>,
        key: &Encryption,
        scope: &'a Scope,
        action: &'a Action,
        (operation, signature, configuration): (String, String, String),
        protocol: Protocol,
    ) -> Result<Self, ApiError> {
        let assignment = &scope.assignment;
        // The journal serializes with the other owner-wide writers before
        // locking permission rows. Keep this order for existing producers.
        if protocol.is_journal() {
            lock_quota(tx, assignment.owner).await?;
        }
        let digest = assignment.current_digest(key)?.ok_or_else(forbidden)?;
        let permission = match assignment.matching(tx, &action.name, Some(&digest)).await? {
            Some((_, false)) => return Err(forbidden()),
            Some((id, true)) => Some(id),
            None => None,
        };
        Ok(Self {
            scope,
            action,
            operation,
            signature,
            configuration,
            permission,
            digest,
        })
    }

    pub(super) async fn insert(
        &self,
        tx: &mut Tx<'_>,
        ciphertext: String,
        protocol: Protocol,
    ) -> Result<Uuid, ApiError> {
        let id = Uuid::new_v4();
        let assignment = &self.scope.assignment;
        let journal = protocol.is_journal();
        // A remembered choice skips the human wait, never the individual
        // dispatch record. Existing pending actions still need a decision.
        // The journal additionally checks the resumed lease before claiming.
        let inserted = sqlx::query(
            "INSERT INTO public.service_action_authorizations
                (id,operation_key,agent_id,approver_user_id,runtime_grant_id,runtime_grant_ref,
                 source,capability_kind,capability_name,runtime,context_key,fingerprint,
                 configuration_fingerprint,policy_source,mode,status,policy_version,encrypted_arguments,
                 preview,notification_due_at,remember_configuration_fingerprint,runtime_permission_id,
                 decision_source,decided_at,claimed_at)
             SELECT $1,$2,$3,$4,$5,$5::uuid::text,'runtime','tool',$6,'openai_messages',$7,
                    $8,$9,'software','ask',
                    CASE WHEN $13::uuid IS NULL THEN 'pending' WHEN $14 THEN 'approved' ELSE 'executing' END,
                    $10,$11,'openai_messages: '||$6,
                    CASE WHEN $13 IS NULL OR $14 THEN clock_timestamp() END,
                    $12,$13,CASE WHEN $13 IS NOT NULL THEN 'runtime_policy' END,
                    CASE WHEN $13 IS NOT NULL THEN clock_timestamp() END,
                    CASE WHEN $13 IS NOT NULL AND NOT $14 THEN clock_timestamp() END
             WHERE (SELECT count(*) FROM public.service_action_authorizations
                    WHERE agent_id=$3 AND status IN ('pending','approved','executing','outcome_unknown'))<50
               AND (SELECT count(*) FROM public.service_action_authorizations
                    WHERE approver_user_id=$4 AND status IN ('pending','approved','executing','outcome_unknown'))<200
             ON CONFLICT(operation_key) DO NOTHING",
        )
        .bind(id)
        .bind(&self.operation)
        .bind(assignment.agent_id)
        .bind(assignment.owner)
        .bind(self.scope.id)
        .bind(&self.action.name)
        .bind(&self.scope.context_key)
        .bind(&self.signature)
        .bind(&self.configuration)
        .bind(assignment.version)
        .bind(ciphertext)
        .bind((journal || self.permission.is_some()).then_some(&self.digest))
        .bind(self.permission)
        .bind(journal)
        .execute(&mut **tx)
        .await?;
        if inserted.rows_affected() != 1 {
            return Err(ApiError::new(
                StatusCode::TOO_MANY_REQUESTS,
                "Authorization unavailable",
            ));
        }
        if self.permission.is_none() {
            notifications::requested(tx).await?;
        }
        Ok(id)
    }

    async fn native_claim(&self, tx: &mut Tx<'_>, row: Stored) -> Result<Value, ApiError> {
        if row.fingerprint != self.signature
            || row.configuration_fingerprint != self.configuration
            || row.capability_name != self.action.name
        {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Runtime action changed",
            ));
        }
        let id = row.id;
        match row.public_status() {
            "approved" => {
                if row.runtime_permission_id.is_some()
                    && self.permission != row.runtime_permission_id
                {
                    return Err(forbidden());
                }
                let changed = sqlx::query(
                    "UPDATE public.service_action_authorizations
                     SET status='executing',claimed_at=clock_timestamp()
                     WHERE id=$1 AND status='approved' AND decision_source='human'
                       AND decided_at IS NOT NULL AND claimed_at IS NULL
                       AND (expires_at IS NULL OR expires_at>clock_timestamp())",
                )
                .bind(id)
                .execute(&mut **tx)
                .await?;
                if changed.rows_affected() != 1 {
                    return Err(forbidden());
                }
                Ok(json!({"request_id":id,"status":"executing","claimed":true}))
            }
            "pending" => Ok(json!({"request_id":id,"status":"pending"})),
            status => Ok(json!({"request_id":id,"status":status,"claimed":false})),
        }
    }

    pub(super) async fn native(
        tx: &mut Tx<'_>,
        key: &Encryption,
        scope: &'a Scope,
        action: &'a Action,
    ) -> Result<Value, ApiError> {
        let (registered, parked) = if let Some(attempt) = scope.attempt_key {
            sqlx::query_as::<_, (bool, bool)>(
                "SELECT coalesce(data->'native_runtime_grant'=to_jsonb($1::uuid),false),
                        status='WAITING_APPROVAL'
                 FROM public.work_attempts WHERE id=$2",
            )
            .bind(scope.id)
            .bind(attempt)
            .fetch_optional(&mut **tx)
            .await?
            .unwrap_or_default()
        } else {
            (false, false)
        };
        if scope.context_key.starts_with("work:") && !registered {
            return Err(forbidden());
        }
        let proposal = Self::prepare(
            tx,
            key,
            scope,
            action,
            action.fingerprints(key, scope)?,
            Protocol::Native,
        )
        .await?;
        lock_quota(tx, scope.assignment.owner).await?;
        if let Some(row) = find(tx, scope, None, Some(&proposal.operation), false).await? {
            return proposal.native_claim(tx, row).await;
        }
        if parked {
            return Err(forbidden());
        }
        let prior = sqlx::query_scalar(
            "SELECT id FROM public.service_action_authorizations WHERE agent_id=$1
              AND runtime_grant_id=$2 AND capability_name=$3 AND fingerprint=$4
              AND configuration_fingerprint=$5 AND status='denied'
              AND created_at>clock_timestamp()-interval '24 hours' LIMIT 1",
        )
        .bind(scope.assignment.agent_id)
        .bind(scope.id)
        .bind(&action.name)
        .bind(&proposal.signature)
        .bind(&proposal.configuration)
        .fetch_optional(&mut **tx)
        .await?;
        if let Some(id) = prior {
            let previous = find(tx, scope, Some(id), None, false)
                .await?
                .ok_or_else(forbidden)?;
            return Ok(json!({"status":previous.public_status(),"request_id":id,"claimed":false}));
        }
        let id = proposal
            .insert(
                tx,
                key.encrypt(&json!(action).to_string()),
                Protocol::Native,
            )
            .await?;
        Ok(if proposal.permission.is_some() {
            json!({"request_id":id,"status":"executing","claimed":true})
        } else {
            json!({"request_id":id,"status":"pending"})
        })
    }
}
