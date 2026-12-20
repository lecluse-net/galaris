//! Resolve a writable human or managed Agent under the existing sharing lock.

use serde_json::Value;
use sqlx::{PgConnection, Postgres, Transaction};
use uuid::Uuid;

use crate::core::{http::ApiError, user::Actor};

#[derive(sqlx::FromRow)]
pub(super) struct Head {
    pub revision: i32,
    pub lock_version: i32,
    pub document_format: String,
    pub native_data_version: Option<i32>,
}

/// Lock both source and policy first. An ACL read after a competing writer
/// commits needs a new statement snapshot, even when the version matches.
pub(super) async fn lock_head(
    db: &mut PgConnection,
    id: Uuid,
) -> Result<Option<Head>, sqlx::Error> {
    sqlx::query_as(
        "SELECT d.revision,d.lock_version,d.document_format,
            CASE WHEN d.document_format='data' AND d.provider_code='native'
                   AND d.storage_kind='text' AND d.content_type='text' AND d.media_type='application/json'
                 THEN d.format_version END AS native_data_version
         FROM public.documents d JOIN public.share_configs s ON s.id=d.share_id
         WHERE d.id=$1 AND d.deleted_at IS NULL AND s.deleted_at IS NULL
           AND s.resource_kind='document' FOR UPDATE OF d,s",
    )
    .bind(id)
    .fetch_optional(db)
    .await
}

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
    let (global, process_admin) = super::live_acl::lock_management(tx, actor).await?;
    let process_admin = allow_legacy_process && process_admin;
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
