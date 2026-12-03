//! Personal Goal classification mutations, owned by the active human.

use galaris_database::{Error, PgConnection, Postgres, Transaction, query, query_scalar};
use serde_json::Value;

const PROJECTION: &str = r#"
    SELECT jsonb_build_object(
        'id', id, 'label', label,
        'created_at', replace(to_char(created_at AT TIME ZONE 'UTC',
            'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
        'created_by', created_by,
        'updated_at', replace(to_char(updated_at AT TIME ZONE 'UTC',
            'YYYY-MM-DD"T"HH24:MI:SS.US"Z"'), '.000000Z', 'Z'),
        'updated_by', updated_by
    ) FROM public.goal_categories
"#;

pub async fn list(db: &mut PgConnection, actor: i32) -> Result<Vec<Value>, Error> {
    let sql = format!("{PROJECTION} WHERE created_by=$1 AND deleted_at IS NULL
                       ORDER BY lower(label), label, id");
    query_scalar(&sql).bind(actor).fetch_all(db).await
}

#[derive(Debug)]
pub enum Rejection {
    Missing,
    Database(Error),
}

impl From<Error> for Rejection {
    fn from(error: Error) -> Self {
        Self::Database(error)
    }
}

async fn category(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i64,
    lock: bool,
) -> Result<Value, Rejection> {
    let suffix = if lock { " FOR UPDATE" } else { "" };
    let sql = format!("{PROJECTION} WHERE id=$1::bigint AND created_by=$2 AND deleted_at IS NULL{suffix}");
    query_scalar(&sql)
        .bind(id).bind(actor)
        .fetch_optional(&mut **tx).await?
        .ok_or(Rejection::Missing)
}

pub async fn create(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    label: &str,
) -> Result<Value, Rejection> {
    // Labels need not be unique, even for the same owner.
    let id: i32 = query_scalar(
        "INSERT INTO public.goal_categories(label, created_by, updated_by)
         VALUES($1, $2, $2) RETURNING id",
    ).bind(label).bind(actor).fetch_one(&mut **tx).await?;
    category(tx, actor, i64::from(id), false).await
}

pub async fn update(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i64,
    label: &str,
) -> Result<Value, Rejection> {
    let before = category(tx, actor, id, true).await?;
    if before["label"] == label && before["updated_by"] == actor {
        return Ok(before);
    }
    query(
        "UPDATE public.goal_categories SET label=$2, updated_at=now(), updated_by=$3
         WHERE id=$1::bigint",
    ).bind(id).bind(label).bind(actor).execute(&mut **tx).await?;
    category(tx, actor, id, false).await
}

/// Remove the classification from all linked Goals, including archived or
/// currently unmanageable Goals. Ownership of the category is the authority
/// for clearing this single field. Other Goal or Document state is not edited.
/// Return every linked Goal for rechecking before post-commit notifications.
pub async fn delete(
    tx: &mut Transaction<'_, Postgres>,
    actor: i32,
    id: i64,
) -> Result<Vec<String>, Rejection> {
    let _category = category(tx, actor, id, true).await?;
    // Assignments take the same category lock before touching the Goal.
    let mut affected: Vec<String> = query_scalar(
        "WITH linked AS MATERIALIZED (
             SELECT id FROM public.goals WHERE category_id = $1::bigint ORDER BY id FOR UPDATE
         )
         UPDATE public.goals AS goal SET category_id=NULL, revision=revision+1,
                updated_at=now(), updated_by=$2
         FROM linked WHERE goal.id=linked.id
         RETURNING goal.id::text",
    ).bind(id).bind(actor).fetch_all(&mut **tx).await?;
    query(
        "UPDATE public.goal_categories
         SET deleted_at=now(), deleted_by=$2, updated_at=coalesce(updated_at,now())
         WHERE id=$1::bigint",
    ).bind(id).bind(actor).execute(&mut **tx).await?;
    affected.sort_unstable();
    Ok(affected)
}

pub async fn live_for_observers(db: &mut PgConnection, goal: &str) -> Result<bool, Error> {
    query_scalar(
        "SELECT EXISTS(SELECT 1 FROM public.goals WHERE id=$1::text::uuid AND deleted_at IS NULL)",
    ).bind(goal).fetch_one(db).await
}
