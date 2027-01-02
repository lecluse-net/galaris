//! Human transitions on the shared journal. Lock the agent before the
//! web session, and take the action lock after authorization is current.
use super::{Tx, notifications};
#[cfg(test)]
use super::Scope;
use crate::app::services::providers::messenger::choices;
use uuid::Uuid;

#[cfg(test)]
pub(in crate::app::services) struct Cancellation {
    id: Uuid,
    viewer: i32,
    active: bool,
    pub(in crate::app::services) owner: i32,
}

#[cfg(test)]
impl Cancellation {
    pub(in crate::app::services) async fn lock(
        db: &mut Tx<'_>,
        scope: &Scope,
        id: Uuid,
    ) -> Result<Option<Self>, sqlx::Error> {
        let row: Option<(bool, i32)> = sqlx::query_as(
            "SELECT a.deleted_at IS NULL,a.user_id FROM public.agents a
             JOIN public.service_action_authorizations r ON r.agent_id=a.id
             WHERE r.id=$1 AND ($2 OR (a.user_id=$3 AND a.deleted_at IS NULL))
             FOR NO KEY UPDATE OF a",
        )
        .bind(id)
        .bind(scope.manage_all)
        .bind(scope.viewer)
        .fetch_optional(&mut **db)
        .await?;
        Ok(row.map(|(active, owner)| Self {
            id,
            viewer: scope.viewer,
            active,
            owner,
        }))
    }

    pub(in crate::app::services) async fn apply(
        self,
        db: &mut Tx<'_>,
    ) -> Result<bool, sqlx::Error> {
        if !self.active {
            return Ok(false);
        }
        let changed = sqlx::query(
            "UPDATE public.service_action_authorizations SET status='invalidated',
               cancelled_by_user_id=$2,cancelled_at=statement_timestamp(),finished_at=statement_timestamp(),
               wake_due_at=statement_timestamp(),encrypted_arguments=NULL,notification_due_at=NULL
             WHERE id=$1 AND status IN ('pending','approved')",
        )
        .bind(self.id)
        .bind(self.viewer)
        .execute(&mut **db)
        .await?;
        if changed.rows_affected() != 1 {
            return Ok(false);
        }
        settled(db, self.id).await?;
        Ok(true)
    }
}

#[cfg(test)]
pub(in crate::app::services) async fn lock_reviewer(
    db: &mut Tx<'_>,
    id: Uuid,
    viewer: i32,
) -> Result<Option<(i32, bool)>, sqlx::Error> {
    sqlx::query_as(
        "SELECT a.id,EXISTS(SELECT FROM public.mail_outbound_deliveries d
           WHERE d.authorization_id=r.id AND d.approval_required)
         FROM public.agents a JOIN public.service_action_authorizations r ON r.agent_id=a.id
         WHERE r.id=$1 AND a.deleted_at IS NULL AND r.approver_user_id=$2 AND (r.source='domain' OR a.user_id=$2)
         FOR NO KEY UPDATE OF a",
    )
    .bind(id)
    .bind(viewer)
    .fetch_optional(&mut **db)
    .await
}

#[derive(sqlx::FromRow)]
#[cfg(test)]
pub(in crate::app::services) struct Pending {
    id: Uuid,
    pub(in crate::app::services) runtime: bool,
    pub(in crate::app::services) name: String,
    pub(in crate::app::services) expired: bool,
}

#[cfg(test)]
impl Pending {
    pub(in crate::app::services) async fn lock(
        db: &mut Tx<'_>,
        id: Uuid,
        agent: i32,
        viewer: i32,
    ) -> Result<Option<Self>, sqlx::Error> {
        sqlx::query_as(
            "SELECT id,source='runtime' AND runtime='openai_messages' AND connection_id IS NULL AS runtime,
                    capability_name AS name, expires_at IS NOT NULL AND expires_at<=clock_timestamp() AS expired
             FROM public.service_action_authorizations WHERE id=$1 AND agent_id=$2 AND status='pending'
               AND approver_user_id=$3 AND NOT dispatch_expected FOR UPDATE",
        )
        .bind(id)
        .bind(agent)
        .bind(viewer)
        .fetch_optional(&mut **db)
        .await
    }

    pub(in crate::app::services) async fn expire(self, db: &mut Tx<'_>) -> Result<(), sqlx::Error> {
        sqlx::query(
            "UPDATE public.service_action_authorizations SET status='expired',wake_due_at=now(),
                    finished_at=now(),notification_due_at=NULL,encrypted_arguments=NULL WHERE id=$1",
        )
        .bind(self.id)
        .execute(&mut **db)
        .await?;
        settled(db, self.id).await
    }

    /// Bind the exact remembered rule and decision in one write. If the
    /// assignment changed, roll back the permission replacement as well.
    pub(in crate::app::services) async fn decide(
        self,
        db: &mut Tx<'_>,
        approved: bool,
        remember: bool,
    ) -> Result<bool, sqlx::Error> {
        let changed = sqlx::query(
            "WITH permission AS (
                SELECT p.id FROM public.service_action_authorizations r
                JOIN public.runtime_action_permissions p ON p.agent_id=r.agent_id AND p.runtime=r.runtime
                  AND p.capability_name=r.capability_name AND p.approver_user_id=r.approver_user_id
                  AND p.configuration_fingerprint=r.remember_configuration_fingerprint
                  AND p.policy_version=r.policy_version AND p.revoked_at IS NULL AND p.allowed=$2
                WHERE r.id=$1 AND $3
             )
             UPDATE public.service_action_authorizations SET
                runtime_permission_id=CASE WHEN $3 THEN (SELECT id FROM permission) ELSE runtime_permission_id END,
                status=CASE WHEN $2 THEN 'approved' ELSE 'denied' END,
                decision_source='human',decided_at=statement_timestamp(),wake_due_at=statement_timestamp(),
                notification_due_at=NULL,encrypted_arguments=CASE WHEN $2 THEN encrypted_arguments END,
                finished_at=CASE WHEN NOT $2 THEN statement_timestamp() END
             WHERE id=$1 AND status='pending' AND (expires_at IS NULL OR expires_at>statement_timestamp())
               AND (NOT $3 OR EXISTS(SELECT FROM permission))",
        )
        .bind(self.id)
        .bind(approved)
        .bind(remember)
        .execute(&mut **db)
        .await?;
        if changed.rows_affected() != 1 {
            return Ok(false);
        }
        settled(db, self.id).await?;
        Ok(true)
    }
}

pub(in crate::app::services) async fn settled(
    db: &mut Tx<'_>,
    id: Uuid,
) -> Result<(), sqlx::Error> {
    choices::sync_authorizations(db, Some(id)).await?;
    notifications::changed(db).await
}
