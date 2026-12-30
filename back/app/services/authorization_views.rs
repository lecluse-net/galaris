//! Read-only snapshots of common decisions for domain-owned journals.

use std::collections::BTreeMap;

#[cfg(test)]
use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;


/// Bind an already locked incoming message to the completed Mail action on
/// that agent and account. A decision for another mailbox cannot be reused.
pub(crate) async fn lock_completed_mail_processing(
    db: &mut PgConnection,
    approval: Uuid,
    agent: i32,
    account: i32,
) -> Result<bool, sqlx::Error> {
    let completed = sqlx::query_scalar::<_, bool>(
        "SELECT true FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2
         AND connection_id=$3 AND capability_name='mail_process' AND status='completed' FOR SHARE",
    )
    .bind(approval)
    .bind(agent)
    .bind(account)
    .fetch_optional(db)
    .await?;
    Ok(completed.is_some())
}

#[derive(FromRow)]
pub(crate) struct AuthorizationReview {
    id: Uuid,
    pub(crate) agent_id: i32,
    pub(crate) connection_id: Option<i32>,
    pub(crate) approver_user_id: i32,
    pub(crate) status: String,
    #[cfg(test)]
    pub(crate) decided_at: Option<DateTime<Utc>>,
    #[cfg(test)]
    pub(crate) decision_source: Option<String>,
    #[cfg(test)]
    pub(crate) created_at: DateTime<Utc>,
    #[cfg(test)]
    pub(crate) expires_at: Option<DateTime<Utc>>,
}

/// Read only decision metadata for identifiers taken from an already scoped
/// domain page. Callers verify the linkage to their row before showing it.
/// This view is never an authorization to act and never changes the journal.
pub(crate) async fn authorization_reviews(
    db: &mut PgConnection,
    identifiers: &[Uuid],
) -> Result<BTreeMap<Uuid, AuthorizationReview>, sqlx::Error> {
    if identifiers.is_empty() {
        return Ok(BTreeMap::new());
    }
    let rows = sqlx::query_as::<_, AuthorizationReview>(
        "SELECT id,agent_id,connection_id,approver_user_id,decided_at,decision_source,created_at,expires_at,
                CASE WHEN status IN ('pending','approved') AND expires_at <= statement_timestamp()
                     THEN 'expired' ELSE status END AS status
         FROM public.service_action_authorizations WHERE id=ANY($1)",
    )
    .bind(identifiers)
    .fetch_all(db)
    .await?;
    Ok(rows.into_iter().map(|row| (row.id, row)).collect())
}

#[cfg(test)]
#[path = "tests/authorization_views/mod.rs"]
mod tests;

/// Resolve a prepared Python Mail operation. Native proposals use
/// authorization_read::answer and their own sealed proof instead. Only the
/// original caller may resume the prepared operation via the durable wake queue.
pub(crate) async fn answer_once(
    tx: &mut sqlx::Transaction<'_, sqlx::Postgres>,
    actor: &crate::core::user::Actor,
    id: Uuid,
    approved: bool,
) -> Result<bool, sqlx::Error> {
    let viewer = actor.user.id;
    if !actor.web_session
        || !crate::core::authorize::lock_any(tx, viewer, actor.role_id, &["PERMISSION_DECIDE"])
            .await?
    {
        return Ok(false);
    }
    let agent: Option<i32> = sqlx::query_scalar(
        "SELECT a.id FROM public.agents a
         JOIN public.service_action_authorizations r ON r.agent_id=a.id
         JOIN public.mail_outbound_deliveries d ON d.authorization_id=r.id AND d.agent_id=a.id
         JOIN public.connections c ON c.id=d.connection_id AND c.agent_id=a.id
             AND c.id=r.connection_id AND c.service_id=r.service_id
         WHERE r.id=$1 AND r.approver_user_id=$2 AND d.approver_user_id=$2
           AND a.deleted_at IS NULL AND (r.source='domain' OR (r.source='mcp' AND a.user_id=$2))
           AND d.approval_required AND d.status IN ('claimed','pending_approval')
           AND r.capability_kind='tool' AND r.capability_name='mail_'||d.delivery_kind
           AND (NOT $3 OR c.active) FOR NO KEY UPDATE OF a,d FOR SHARE OF c",
    )
    .bind(id)
    .bind(viewer)
    .bind(approved)
    .fetch_optional(&mut **tx)
    .await?;
    let Some(agent) = agent else { return Ok(false) };
    let changed = sqlx::query(
        "UPDATE public.service_action_authorizations SET
            status=CASE WHEN $2 THEN 'approved' ELSE 'denied' END,
            decision_source='human',decided_at=clock_timestamp(),wake_due_at=clock_timestamp(),
            notification_due_at=NULL,encrypted_arguments=CASE WHEN $2 THEN encrypted_arguments END,
            finished_at=CASE WHEN NOT $2 THEN clock_timestamp() END
         WHERE id=$1 AND status='pending' AND approver_user_id=$3 AND agent_id=$4
           AND (expires_at IS NULL OR expires_at>clock_timestamp())",
    )
    .bind(id)
    .bind(approved)
    .bind(viewer)
    .bind(agent)
    .execute(&mut **tx)
    .await?;
    if changed.rows_affected() != 1 {
        return Ok(false);
    }
    super::authorization_read::journal::settled(tx, id).await?;
    Ok(true)
}
