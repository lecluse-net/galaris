//! Native definition persistence. The definition row serializes grants, edits,
//! restores, archive operations and deletion of historical revisions.
use axum::http::{HeaderMap, StatusCode};
use serde_json::Value;
use sqlx::{FromRow, PgConnection, Postgres, Row, Transaction, postgres::PgRow};
use uuid::Uuid;

use super::run_access::{Grants, NATIVE_ACL, NATIVE_WRITE_ACL, PRINCIPALS, SHARE_CONFIG};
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
    "d.id,d.revision,d.archived,CASE WHEN d.allowed THEN d.bpmn_xml END AS bpmn_xml,
    CASE WHEN d.allowed THEN (
        SELECT nullif(r.bpmn_sources,'null'::jsonb) FROM public.process_definition_revisions r
        WHERE r.process_id=d.id AND r.revision=d.revision
    ) END AS sources";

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
    let row = sqlx::query(sqlx::AssertSqlSafe(format!(
        "{PRINCIPALS}
         SELECT d.allowed,{columns} FROM (
             SELECT d.*,coalesce({acl},false) AS allowed,
                    coalesce($5 OR d.owner_user_id=$2 OR d.agent_id IN
                        (SELECT id FROM principals),false) AS can_manage
             FROM public.process_definitions d {SHARE_CONFIG}
             WHERE d.code=$1 AND d.bpmn_xml IS NOT NULL AND d.deleted_at IS NULL
         ) d"
    )))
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
        "SELECT id FROM public.process_definitions
         WHERE code=$1 AND bpmn_xml IS NOT NULL AND deleted_at IS NULL FOR UPDATE",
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
            "DELETE FROM public.process_definition_revisions WHERE process_id=$1 AND revision=$2::bigint",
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
                "SELECT true FROM public.process_definitions d
                 JOIN public.share_configs c ON c.id=d.share_id
                 WHERE d.id=$1 AND d.revision=$2 AND d.deleted_at IS NULL AND NOT d.archived
                 FOR SHARE OF d,c SKIP LOCKED",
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
            "SELECT bpmn_xml,bpmn_sources FROM public.process_definition_revisions
             WHERE process_id=$1 AND revision=$2 FOR SHARE",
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
            "WITH config AS (
                 INSERT INTO public.share_configs(id,resource_kind)
                 VALUES(gen_random_uuid(),'process') RETURNING id
             ), created AS (
                 INSERT INTO public.process_definitions(
                     agent_id,owner_user_id,service_id,engine_process_id,code,label,description,
                     bpmn_xml,share_id,share_kind,created_by)
                 SELECT $1,$2,$3,$4,$4,$5,$6,$7,config.id,'process',$8 FROM config
                 ON CONFLICT DO NOTHING RETURNING id,agent_id,bpmn_xml
             )
             INSERT INTO public.process_definition_revisions(
                 id,process_id,revision,bpmn_xml,bpmn_sources,author_agent_id)
             SELECT gen_random_uuid(),id,1,bpmn_xml,$9,agent_id FROM created RETURNING process_id",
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
            "WITH content AS (
                SELECT d.id,d.bpmn_xml IS DISTINCT FROM $2 OR
                    coalesce(r.bpmn_sources,'null'::jsonb)<>coalesce($3::jsonb,'null'::jsonb) AS revised,
                    d.label IS DISTINCT FROM coalesce($5,d.label) OR
                    d.description IS DISTINCT FROM coalesce($6,d.description) AS renamed
                FROM public.process_definitions d LEFT JOIN public.process_definition_revisions r
                  ON r.process_id=d.id AND r.revision=d.revision
                WHERE d.id=$1 AND d.revision=$7
             ), updated AS (
                UPDATE public.process_definitions d SET bpmn_xml=$2,
                    revision=d.revision+content.revised::int,lock_version=d.lock_version+1,
                    label=coalesce($5,d.label),description=coalesce($6,d.description),
                    updated_by=$4,updated_at=clock_timestamp()
                FROM content WHERE d.id=content.id AND d.revision=$7
                RETURNING d.id,d.revision,content.revised,content.renamed
             ), cleared AS (
                DELETE FROM public.process_parallel_start_groups g USING updated u
                WHERE g.process_id=u.id AND u.revised
             ), history AS (
                INSERT INTO public.process_definition_revisions(
                    id,process_id,revision,bpmn_xml,bpmn_sources,author_agent_id)
                SELECT gen_random_uuid(),id,revision,$2,$3,$8 FROM updated WHERE revised
             )
             SELECT revised,renamed FROM updated",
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
        "WITH cleared AS (
             DELETE FROM public.process_parallel_start_groups WHERE process_id=$1 AND $2
         )
         UPDATE public.process_definitions SET archived=$2,updated_at=clock_timestamp(),updated_by=$3
         WHERE id=$1 AND archived<>$2",
    )
    .bind(id)
    .bind(archived)
    .bind(user)
    .execute(&mut **tx)
    .await?;
    Ok(update.rows_affected() == 1)
}
