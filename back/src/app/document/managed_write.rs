//! Resolve a writable human or managed Agent under the existing sharing lock.

use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::core::{authorize, http::ApiError, user::Actor};

pub(super) struct Writer {
    pub(super) user: i32,
    pub(super) agent: Option<i32>,
    pub(super) global: bool,
    pub(super) process_admin: bool,
}

pub(super) async fn find(
    tx: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    document: Uuid,
    allow_legacy_process: bool,
) -> Result<Option<Writer>, ApiError> {
    let global =
        authorize::lock_any(tx, actor.user.id, actor.role_id, &["AGENT_MANAGE_ALL"]).await?;
    let process_admin = allow_legacy_process
        && authorize::lock_any(tx, actor.user.id, actor.role_id, &["PROCESS_ADMIN"]).await?;
    let selected = sqlx::query_scalar::<_, Option<i32>>(concat!(
        include_str!("access.sql"),
        " SELECT p.agent_id FROM document d CROSS JOIN permissions p
          WHERE NOT d.read_only AND p.level >= 2 ORDER BY p.agent_id NULLS FIRST LIMIT 1"
    ))
    .bind(document)
    .bind(actor.user.id)
    .bind(None::<i32>)
    .bind(process_admin)
    .bind(global)
    .bind(true)
    .fetch_optional(&mut **tx)
    .await?;
    // Some(None) is the human actor. No row at all is an access denial.
    Ok(selected.map(|agent| Writer {
        user: actor.user.id,
        agent,
        global,
        process_admin,
    }))
}

impl Writer {
    pub(super) async fn public(
        &self,
        db: &mut PgConnection,
        document: Uuid,
    ) -> Result<Value, ApiError> {
        public(
            db,
            document,
            self.user,
            self.agent,
            self.global,
            self.process_admin,
        )
        .await
    }

    pub(super) async fn public_if_visible(
        &self,
        db: &mut PgConnection,
        document: Uuid,
    ) -> Result<Option<Value>, ApiError> {
        public_if_visible(
            db,
            document,
            self.user,
            self.agent,
            self.global,
            self.process_admin,
        )
        .await
    }
}

pub(super) async fn public(
    db: &mut PgConnection,
    document: Uuid,
    user: i32,
    agent: Option<i32>,
    global: bool,
    process_admin: bool,
) -> Result<Value, ApiError> {
    public_if_visible(db, document, user, agent, global, process_admin)
        .await?
        .ok_or_else(|| sqlx::Error::RowNotFound.into())
}

async fn public_if_visible(
    db: &mut PgConnection,
    document: Uuid,
    user: i32,
    agent: Option<i32>,
    global: bool,
    process_admin: bool,
) -> Result<Option<Value>, ApiError> {
    let mut output: Option<Value> = sqlx::query_scalar(concat!(
        include_str!("access.sql"),
        " SELECT ",
        include_str!("public-fields.sql"),
        " FROM access a JOIN public.documents d ON d.id=a.id WHERE a.allowed"
    ))
    .bind(document)
    .bind(user)
    .bind(agent)
    .bind(process_admin)
    .bind(global)
    .bind(false)
    .fetch_optional(db)
    .await?;
    if let Some(item) = &mut output {
        super::source::normalize_dates(item)?;
    }
    Ok(output)
}
