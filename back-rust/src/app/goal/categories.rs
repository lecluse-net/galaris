use chrono::{DateTime, Utc};
use serde::Serialize;
use sqlx::{FromRow, PgConnection};

#[derive(FromRow, Serialize)]
pub(super) struct Category {
    id: i32,
    label: String,
    created_at: DateTime<Utc>,
    created_by: i32,
    updated_at: Option<DateTime<Utc>>,
    updated_by: Option<i32>,
}

pub(super) async fn list(db: &mut PgConnection, user: i32) -> Result<Vec<Category>, sqlx::Error> {
    sqlx::query_as(
        "SELECT id, label, created_at, created_by, updated_at, updated_by
         FROM public.goal_categories
         WHERE created_by = $1 AND deleted_at IS NULL
         ORDER BY lower(label), label, id",
    )
    .bind(user)
    .fetch_all(db)
    .await
}

pub(super) async fn create(
    db: &mut PgConnection,
    user: i32,
    label: &str,
) -> Result<Category, sqlx::Error> {
    sqlx::query_as(
        "INSERT INTO public.goal_categories (created_by, label) VALUES ($1, $2)
         RETURNING id, label, created_at, created_by, updated_at, updated_by",
    )
    .bind(user)
    .bind(label)
    .fetch_one(db)
    .await
}

pub(super) async fn rename(
    db: &mut PgConnection,
    user: i32,
    id: i32,
    label: &str,
) -> Result<Option<Category>, sqlx::Error> {
    sqlx::query_as(
        "UPDATE public.goal_categories
         SET label = $3,
             updated_at = CASE WHEN label <> $3 THEN now() ELSE updated_at END,
             updated_by = CASE WHEN label <> $3 THEN $1 ELSE updated_by END
         WHERE created_by = $1 AND id = $2 AND deleted_at IS NULL
         RETURNING id, label, created_at, created_by, updated_at, updated_by",
    )
    .bind(user)
    .bind(id)
    .bind(label)
    .fetch_optional(db)
    .await
}

pub(super) async fn delete(
    db: &mut PgConnection,
    user: i32,
    id: i32,
) -> Result<bool, sqlx::Error> {
    // The category must be locked before any referencing Goals. This includes
    // historized Goals so a later restoration cannot resurrect a classification.
    let updated = sqlx::query(
        "UPDATE public.goal_categories SET deleted_at = now(), deleted_by = $1
         WHERE created_by = $1 AND id = $2 AND deleted_at IS NULL",
    )
    .bind(user)
    .bind(id)
    .execute(&mut *db)
    .await?;
    if updated.rows_affected() == 0 {
        return Ok(false);
    }
    let goals = sqlx::query_scalar(
        "UPDATE public.goals SET category_id = NULL, revision = revision + 1,
                                 updated_at = now(), updated_by = $1
         WHERE category_id = $2 RETURNING id",
    )
    .bind(user)
    .bind(id)
    .fetch_all(&mut *db)
    .await?;
    crate::app::memory::stage_goal_projections(db, &goals).await?;
    for goal in goals {
        crate::core::websocket::notify(db, "goal.update", None, serde_json::json!({"id":goal})).await?;
    }
    Ok(true)
}
