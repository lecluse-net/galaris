//! Read-only snapshots of common decisions for domain-owned journals.

use std::collections::BTreeMap;

#[cfg(test)]
use chrono::{DateTime, Utc};
use sqlx::{FromRow, PgConnection};
use uuid::Uuid;

const MAX_REVIEWS: usize = 500;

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
    if identifiers.len() > MAX_REVIEWS {
        return Err(sqlx::Error::Protocol(
            "Read at most 500 authorization decisions".into(),
        ));
    }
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
mod tests {
    use super::*;

    #[tokio::test]
    #[ignore = "requires the synchronized disposable Rust integration database"]
    async fn postgres_authorization_reviews_expire_open_decisions_without_mutating_the_journal()
    -> Result<(), Box<dyn std::error::Error>> {
        let settings = crate::core::settings::Settings::from_env()?;
        assert_eq!(settings.app_env, "test");
        assert_eq!(settings.database.name, "rust_test");
        let pool = crate::core::database::pool(&settings.database);
        let mut tx = pool.begin().await?;
        let marker = Uuid::new_v4().simple().to_string();
        let (agent, approver): (i32, i32) = sqlx::query_as(
            "WITH owner AS (
                INSERT INTO public.users (email,hashed_password,is_active)
                VALUES ($1,'synthetic',true) RETURNING id
             ), title AS (
                INSERT INTO public.titles (label,gender) VALUES ('Fixture','N') RETURNING id
             )
             INSERT INTO public.agents (code,user_id,title_id,first_name,last_name)
             SELECT $2,owner.id,title.id,'Fixture','Authorization Review' FROM owner,title
             RETURNING id,user_id",
        )
        .bind(format!("review-{marker}@example.invalid"))
        .bind(format!("review-{marker}"))
        .fetch_one(&mut *tx)
        .await?;
        let identifiers = [
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
            Uuid::new_v4(),
        ];
        for (index, status) in ["pending", "approved", "denied", "pending"]
            .into_iter()
            .enumerate()
        {
            sqlx::query(
                "INSERT INTO public.service_action_authorizations (
                    id,operation_key,agent_id,approver_user_id,source,capability_kind,capability_name,
                    runtime,context_key,fingerprint,configuration_fingerprint,policy_source,mode,status,
                    policy_version,preview,expires_at,decided_at,decision_source,encrypted_arguments)
                 VALUES ($1,$2,$3,$4,'mcp','tool','mail_process','internal','fixture','fixture','fixture',
                    'software','ask',$5,1,'fixture',now() + $6 * interval '1 minute',
                    CASE WHEN $5<>'pending' THEN now() END,
                    CASE WHEN $5<>'pending' THEN 'human' END,'synthetic ciphertext')",
            )
            .bind(identifiers[index])
            .bind(format!("review-{marker}-{index}"))
            .bind(agent)
            .bind(approver)
            .bind(status)
            .bind(if index == 3 { 60.0_f64 } else { -1.0_f64 })
            .execute(&mut *tx)
            .await?;
        }
        let unrequested = Uuid::new_v4();
        let requested = [
            identifiers[0],
            identifiers[1],
            identifiers[2],
            identifiers[3],
            identifiers[3],
            unrequested,
        ];
        let rows = authorization_reviews(&mut tx, &requested).await?;
        assert_eq!(rows.len(), 4);
        assert_eq!(rows[&identifiers[0]].status, "expired");
        assert_eq!(rows[&identifiers[1]].status, "expired");
        assert_eq!(rows[&identifiers[2]].status, "denied");
        assert_eq!(rows[&identifiers[3]].status, "pending");
        let approved = &rows[&identifiers[1]];
        assert_eq!(approved.agent_id, agent);
        assert_eq!(approved.approver_user_id, approver);
        assert_eq!(approved.connection_id, None);
        assert_eq!(approved.decision_source.as_deref(), Some("human"));
        assert_eq!(approved.decided_at, Some(approved.created_at));
        assert!(approved.expires_at < approved.decided_at);
        let persisted: String = sqlx::query_scalar(
            "SELECT status FROM public.service_action_authorizations WHERE id=$1",
        )
        .bind(identifiers[1])
        .fetch_one(&mut *tx)
        .await?;
        assert_eq!(persisted, "approved");
        assert!(authorization_reviews(&mut tx, &[]).await?.is_empty());
        assert!(
            authorization_reviews(&mut tx, &[unrequested; MAX_REVIEWS + 1])
                .await
                .is_err()
        );
        tx.rollback().await?;
        Ok(())
    }
}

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
