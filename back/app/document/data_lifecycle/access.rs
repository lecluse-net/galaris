//! Data reads always apply the document policy in the caller's transaction.
//! Select the smallest projection the operation needs. Metadata-only paths
//! must not send or hash the Data document's JSON.
use super::*;
use sqlx::{FromRow, postgres::PgRow};

pub(super) async fn access_scope(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    lock: bool,
) -> Result<(bool, bool), ApiError> {
    let codes = &["AGENT_MANAGE_ALL", "DOCUMENT_ADMIN", "DATASET_ADMIN"];
    let grants = if lock {
        authorize::lock_granted_codes_in(tx, actor.user.id, actor.role_id, codes).await?
    } else {
        authorize::granted_codes_in(&mut **tx, actor, codes).await?
    };
    Ok((
        grants.contains("AGENT_MANAGE_ALL"),
        ADMIN.iter().any(|code| grants.contains(*code)),
    ))
}

pub(super) struct Access {
    user: i32,
    selected: Option<i32>,
    pub(super) global: bool,
    managed: bool,
    pub(super) admin: bool,
}

impl Access {
    /// Editing as a specific human or agent cannot borrow another actor's rights.
    pub(super) fn exact(user: i32, selected: Option<i32>, global: bool) -> Self {
        Self {
            user,
            selected,
            global,
            managed: false,
            admin: false,
        }
    }

    pub(super) async fn managed(
        tx: &mut Transaction<'_, Postgres>,
        actor: &Actor,
        id: Uuid,
        lock: bool,
    ) -> Result<Self, ApiError> {
        if lock {
            Self::lock_data(tx, id).await?;
        }
        let (global, admin) = access_scope(tx, actor, lock).await?;
        Ok(Self::manager(actor.user.id, global, admin))
    }

    pub(super) fn manager(user: i32, global: bool, admin: bool) -> Self {
        Self {
            user,
            selected: None,
            global,
            managed: true,
            admin,
        }
    }

    pub(super) async fn lock_data(db: &mut PgConnection, id: Uuid) -> Result<(), ApiError> {
        super::super::managed_write::lock_head(db, id)
            .await?
            .filter(|head| head.document_format == "data")
            .ok_or_else(unavailable)?;
        Ok(())
    }

    pub(super) async fn permissions(
        &self,
        db: &mut PgConnection,
        id: Uuid,
    ) -> Result<Permissions, ApiError> {
        self.fetch(
            db,
            id,
            concat!(
                include_str!("../access.sql"),
                include_str!("authorized.sql"),
                "SELECT can_write,can_manage FROM authorized_data"
            ),
        )
        .await?
        .ok_or_else(unavailable)
    }

    pub(super) async fn fetch<Row>(
        &self,
        db: &mut PgConnection,
        id: Uuid,
        sql: &'static str,
    ) -> Result<Option<Row>, sqlx::Error>
    where
        Row: for<'r> FromRow<'r, PgRow> + Send + Unpin,
    {
        sqlx::query_as(sql)
            .bind(id)
            .bind(self.user)
            .bind(self.selected)
            .bind(false) // Data never authorizes an orphan Process.
            .bind(self.global)
            .bind(self.managed)
            .bind(self.admin)
            .fetch_optional(db)
            .await
    }

    pub(super) async fn record(
        &self,
        db: &mut PgConnection,
        id: Uuid,
    ) -> Result<Option<Dataset>, sqlx::Error> {
        self.fetch(
            db,
            id,
            concat!(
                include_str!("../access.sql"),
                include_str!("authorized.sql"),
                include_str!("record.sql")
            ),
        )
        .await
    }
}

pub(super) async fn record(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    lock: bool,
) -> Result<Dataset, ApiError> {
    Access::managed(tx, actor, id, lock)
        .await?
        .record(tx, id)
        .await?
        .ok_or_else(unavailable)
}

#[derive(sqlx::FromRow)]
pub(super) struct Permissions {
    pub can_write: bool,
    pub can_manage: bool,
}

pub(super) async fn permissions(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    lock: bool,
) -> Result<Permissions, ApiError> {
    Access::managed(tx, actor, id, lock)
        .await?
        .permissions(tx, id)
        .await
}

/// Read the JSON and its exact revision together under the feature's own
/// privileges and the Data document's live grants.
pub(crate) async fn source_snapshot(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    id: Uuid,
    lock: bool,
) -> Result<(String, i32), ApiError> {
    Access::managed(tx, actor, id, lock).await?
        .fetch(tx, id, concat!(
            include_str!("../access.sql"),
            include_str!("authorized.sql"),
            "SELECT d.content,d.revision FROM authorized_data a JOIN public.documents d ON d.id=a.id"
        )).await?
        .ok_or_else(unavailable)
}
