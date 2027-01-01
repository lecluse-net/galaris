//! Native definition persistence. The definition row serializes grants, edits,
//! restores, archive operations and deletion of historical revisions.
use crate::app::process::persistence::definition_store as statements;
use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Postgres, Row, Transaction, postgres::PgRow};
use uuid::Uuid;

use super::run_access::{Grants, NATIVE_ACL, NATIVE_WRITE_ACL};
use crate::core::{
    http::{ApiError, AppState},
    user::Actor,
};

type Tx<'a> = Transaction<'a, Postgres>;
pub(super) const READ: &[&str] = &["PROCESS_READ", "PROCESS_EDIT", "PROCESS_ADMIN"];
pub(super) const WRITE: &[&str] = &["PROCESS_EDIT", "PROCESS_ADMIN"];

#[derive(FromRow)]
pub(super) struct Definition {
    pub(super) id: i32,
    pub(super) revision: i32,
    pub(super) share_id: Uuid,
    pub(super) agent_id: Option<i32>,
    pub(super) owner_user_id: Option<i32>,
    pub(super) lock_version: i32,
    pub(super) can_manage: bool,
}

#[derive(FromRow)]
pub(super) struct Current {
    pub(super) id: i32,
    pub(super) revision: i32,
    pub(super) archived: bool,
    pub(super) bpmn_xml: String,
    pub(super) sources: Option<Value>,
}

fn not_found() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Process not found")
}

fn denied() -> ApiError {
    ApiError::new(StatusCode::FORBIDDEN, "Process edit access denied")
}

const METADATA: &str =
    "d.id,d.revision,d.share_id,d.agent_id,d.owner_user_id,d.lock_version,d.can_manage";
const XML: &str = "d.id,d.revision,d.archived,CASE WHEN d.allowed THEN d.bpmn_xml END AS bpmn_xml,
                   NULL::jsonb AS sources";
const BUNDLE: &str =
    statements::BUNDLE;

/// Choose only the projection needed by the consumer. Keep large XML and
/// imports out of metadata reads and inaccessible responses.
async fn load<T: for<'r> FromRow<'r, PgRow>>(
    db: &mut PgConnection,
    code: &str,
    actor: &Actor,
    acl: &'static str,
    (global, admin): (bool, bool),
    columns: &'static str,
) -> Result<T, ApiError> {
    let row = sqlx::query(sqlx::AssertSqlSafe(statements::load(&columns, &acl)))
    .bind(code)
    .bind(actor.user.id)
    .bind(global)
    .bind(None::<i32>)
    .bind(admin)
    .fetch_optional(db)
    .await?
    .ok_or_else(not_found)?;
    if !row.try_get::<bool, _>("allowed")? {
        return Err(denied());
    }
    Ok(T::from_row(&row)?)
}

async fn reserve<T: for<'r> FromRow<'r, PgRow>>(
    tx: &mut Tx<'_>,
    code: &str,
    actor: &Actor,
    headers: &HeaderMap,
    columns: &'static str,
) -> Result<T, ApiError> {
    sqlx::query(
        statements::RESERVE,
    )
    .bind(code)
    .fetch_optional(&mut **tx)
    .await?
    .ok_or_else(not_found)?;
    // Read grants, version and imports in fresh statements after any lock
    // wait. A joined FOR UPDATE could return the previous revision's imports.
    let scope = Grants::pin(tx, actor, headers, WRITE).await?.management();
    load(tx, code, actor, NATIVE_WRITE_ACL, scope, columns).await
}

pub(super) async fn snapshot(
    state: &AppState,
    actor: &Actor,
    headers: &HeaderMap,
) -> Result<(Tx<'static>, (bool, bool)), ApiError> {
    let mut tx = state
        .pool
        .begin_with("BEGIN ISOLATION LEVEL REPEATABLE READ, READ ONLY")
        .await?;
    let scope = Grants::require(&mut tx, actor, headers, READ)
        .await?
        .management();
    Ok((tx, scope))
}

impl Definition {
    pub(super) async fn read(
        db: &mut PgConnection,
        code: &str,
        actor: &Actor,
        scope: (bool, bool),
    ) -> Result<Self, ApiError> {
        load(db, code, actor, NATIVE_ACL, scope, METADATA).await
    }

    pub(super) async fn lock(
        tx: &mut Tx<'_>,
        code: &str,
        actor: &Actor,
        headers: &HeaderMap,
    ) -> Result<Self, ApiError> {
        reserve(tx, code, actor, headers, METADATA).await
    }

    pub(super) async fn remove_revision(
        &self,
        db: &mut PgConnection,
        revision: i64,
    ) -> Result<(), ApiError> {
        if revision >= i64::from(self.revision) {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "The current Process revision cannot be deleted",
            ));
        }
        let removed = sqlx::query(
            statements::REMOVE_REVISION_DELETE_DEFINITION_REVISIONS,
        )
        .bind(self.id)
        .bind(revision)
        .execute(db)
        .await?;
        if removed.rows_affected() == 0 {
            return Err(missing_revision());
        }
        Ok(())
    }
}

pub(super) async fn definition_access(
    db: &mut PgConnection,
    code: &str,
    actor: &Actor,
    acl: &'static str,
) -> Result<Definition, ApiError> {
    let scope = Grants::read(db, actor).await?.management();
    load(db, code, actor, acl, scope, METADATA).await
}

fn missing_revision() -> ApiError {
    ApiError::new(StatusCode::NOT_FOUND, "Process revision not found")
}

impl Current {
    /// Validate a caller against the target the editor can currently read.
    /// A concurrent edit can already hold the caller or child in reverse
    /// order. In that case report a revision conflict instead of deadlocking.
    pub(super) async fn call_target(
        db: &mut PgConnection,
        code: &str,
        actor: &Actor,
        scope: (bool, bool),
        saving: bool,
    ) -> Result<Option<String>, ApiError> {
        let current = match Self::read(db, code, actor, scope, false).await {
            Ok(row) if !row.archived => row,
            Ok(_) => return Ok(None),
            Err(error)
                if matches!(
                    error.status(),
                    StatusCode::NOT_FOUND | StatusCode::FORBIDDEN
                ) =>
            {
                return Ok(None);
            }
            Err(error) => return Err(error),
        };
        if saving {
            let pinned = sqlx::query_scalar::<_, bool>(
                statements::CALL_TARGET_SELECT_DEFINITIONS,
            )
            .bind(current.id)
            .bind(current.revision)
            .fetch_optional(&mut *db)
            .await?;
            if pinned.is_none() {
                return Err(ApiError::new(
                    StatusCode::CONFLICT,
                    "Called process changed. Retry the edit.",
                ));
            }
            // Permissions can change independently of the definition revision.
            if let Err(error) = Definition::read(db, code, actor, scope).await {
                return match error.status() {
                    StatusCode::NOT_FOUND | StatusCode::FORBIDDEN => Ok(None),
                    _ => Err(error),
                };
            }
        }
        Ok(Some(current.bpmn_xml))
    }

    pub(super) async fn read(
        db: &mut PgConnection,
        code: &str,
        actor: &Actor,
        scope: (bool, bool),
        bundle: bool,
    ) -> Result<Self, ApiError> {
        load(
            db,
            code,
            actor,
            NATIVE_ACL,
            scope,
            if bundle { BUNDLE } else { XML },
        )
        .await
    }

    pub(super) async fn lock(
        tx: &mut Tx<'_>,
        code: &str,
        actor: &Actor,
        headers: &HeaderMap,
        bundle: bool,
    ) -> Result<Self, ApiError> {
        reserve(tx, code, actor, headers, if bundle { BUNDLE } else { XML }).await
    }

    pub(super) async fn restore_source(
        &self,
        db: &mut PgConnection,
        revision: i32,
        expected: i32,
    ) -> Result<(String, Option<Value>), ApiError> {
        let source = sqlx::query_as(
            statements::RESTORE_SOURCE_SELECT_DEFINITION_REVISIONS,
        )
        .bind(self.id)
        .bind(revision)
        .fetch_optional(db)
        .await?
        .ok_or_else(missing_revision)?;
        self.expect_revision(expected)?;
        Ok(source)
    }

    pub(super) fn expect_revision(&self, expected: i32) -> Result<(), ApiError> {
        if self.revision != expected {
            return Err(ApiError::new(
                StatusCode::CONFLICT,
                "Process revision changed; reload before saving",
            ));
        }
        Ok(())
    }
}

pub(super) struct New<'a> {
    pub(super) agent: Option<i32>,
    pub(super) owner: Option<i32>,
    pub(super) service: i32,
    pub(super) code: &'a str,
    pub(super) title: &'a str,
    pub(super) description: Option<&'a str>,
    pub(super) xml: &'a str,
    pub(super) sources: Option<&'a Value>,
}

impl New<'_> {
    /// A duplicate code aborts the caller transaction, including the share.
    pub(super) async fn insert(
        self,
        tx: &mut Tx<'_>,
        user: i32,
    ) -> Result<Option<i32>, sqlx::Error> {
        sqlx::query_scalar(
            statements::INSERT_INSERT_SHARE_CONFIGS,
        )
        .bind(self.agent)
        .bind(self.owner)
        .bind(self.service)
        .bind(self.code)
        .bind(self.title)
        .bind(self.description)
        .bind(self.xml)
        .bind(user)
        .bind(self.sources)
        .fetch_optional(&mut **tx)
        .await
    }
}

pub(super) struct Save<'a> {
    pub(super) id: i32,
    pub(super) expected: i32,
    pub(super) xml: &'a str,
    pub(super) sources: Option<&'a Value>,
    pub(super) title: Option<&'a str>,
    pub(super) description: Option<&'a str>,
    pub(super) author: Option<i32>,
}

#[derive(FromRow)]
pub(super) struct Changes {
    pub(super) revised: bool,
    pub(super) renamed: bool,
}

impl Save<'_> {
    /// Both human and MCP edits advance the editor lock. Only changed
    /// content writes history and invalidates incomplete parallel starts.
    pub(super) async fn apply(self, tx: &mut Tx<'_>, user: i32) -> Result<Changes, sqlx::Error> {
        sqlx::query_as(
            statements::APPLY_SELECT_COALESCE,
        )
        .bind(self.id)
        .bind(self.xml)
        .bind(self.sources)
        .bind(user)
        .bind(self.title)
        .bind(self.description)
        .bind(self.expected)
        .bind(self.author)
        .fetch_one(&mut **tx)
        .await
    }
}

pub(super) async fn set_archived(
    tx: &mut Tx<'_>,
    id: i32,
    archived: bool,
    user: i32,
) -> Result<bool, sqlx::Error> {
    let update = sqlx::query(
        statements::SET_ARCHIVED_DELETE_PARALLEL_START_GROUPS,
    )
    .bind(id)
    .bind(archived)
    .bind(user)
    .execute(&mut **tx)
    .await?;
    Ok(update.rows_affected() == 1)
}
