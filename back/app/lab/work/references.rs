//! A reference never owns Work data. Pin the source and its live manager
//! before changing membership, including idempotent and delegated writes.
use super::{Diagnosis, Summary};
use sqlx::PgConnection;
use uuid::Uuid;

const SOURCE: &str = concat!(
    include_str!("../work.sql"),
    " AND w.id=$2 AND ($1 IS NULL OR EXISTS(
         SELECT FROM public.agents owner WHERE owner.id=w.agent_id AND owner.user_id=$1
           AND owner.deleted_at IS NULL FOR SHARE))"
);

pub(super) async fn attach(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
    delegated: bool,
) -> Result<Option<Summary>, sqlx::Error> {
    let lock = if delegated { "UPDATE" } else { "SHARE" };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "WITH visible AS MATERIALIZED ({SOURCE} FOR {lock} OF w), attached AS (
             INSERT INTO lab_work_items(work_id) SELECT work_id FROM visible WHERE true
             ON CONFLICT(work_id) DO NOTHING
         ) SELECT * FROM visible"
    )))
    .bind(owner)
    .bind(id)
    .fetch_optional(db)
    .await
}

pub(super) async fn detach(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
) -> Result<bool, sqlx::Error> {
    let result = sqlx::query(sqlx::AssertSqlSafe(format!(
        "DELETE FROM lab_work_items
         WHERE work_id IN (SELECT work_id FROM ({SOURCE} FOR SHARE OF w) v)"
    )))
    .bind(owner)
    .bind(id)
    .execute(db)
    .await?;
    Ok(result.rows_affected() == 1)
}

pub(super) async fn lock_source(
    db: &mut PgConnection,
    owner: Option<i32>,
    id: Uuid,
) -> Result<Option<Summary>, sqlx::Error> {
    sqlx::query_as(sqlx::AssertSqlSafe(format!("{SOURCE} FOR UPDATE OF w")))
        .bind(owner)
        .bind(id)
        .fetch_optional(db)
        .await
}

/// A diagnosis requires both a visible source and a current registration.
/// Generation and publication additionally lock both, unlike read-only HTTP.
pub(super) async fn selected(
    db: &mut PgConnection,
    id: Uuid,
    owner: Option<i32>,
    lock: bool,
) -> Result<Option<(i32, bool)>, sqlx::Error> {
    let lock = if lock { " FOR SHARE" } else { "" };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT w.revision,EXISTS(SELECT FROM public.lab_work_items l WHERE l.work_id=w.id{lock})
         FROM public.work w WHERE w.id=$1 AND w.deleted_at IS NULL
           AND ($2::integer IS NULL OR EXISTS(
             SELECT FROM public.agents a WHERE a.id=w.agent_id AND a.user_id=$2
               AND a.deleted_at IS NULL{lock})){lock}"
    )))
    .bind(id)
    .bind(owner)
    .fetch_optional(db)
    .await
}

pub(super) async fn diagnoses(
    db: &mut PgConnection,
    id: Uuid,
    limit: i64,
    page: Option<i64>,
) -> Result<Vec<Diagnosis>, sqlx::Error> {
    let order = match page {
        Some(_) => "ORDER BY created_at,id LIMIT $2 OFFSET $3 FOR SHARE",
        None => "ORDER BY created_at DESC,id DESC LIMIT $2 OFFSET $3",
    };
    sqlx::query_as(sqlx::AssertSqlSafe(format!(
        "SELECT id,work_id,work_revision,language,prompt_version,model,
                content,evidence_coverage AS evidence,duration,cost,created_at,created_by
         FROM lab_work_diagnoses WHERE work_id=$1 AND deleted_at IS NULL {order}"
    )))
    .bind(id)
    .bind(limit)
    .bind(page.unwrap_or(0))
    .fetch_all(db)
    .await
}
