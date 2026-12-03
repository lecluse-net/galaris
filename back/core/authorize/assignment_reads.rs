//! Public role assignments without credentials or historical revocations.

use galaris_database::{Error, PgConnection, PgRow, Row, query, query_scalar};
use serde::Serialize;

#[derive(Serialize)]
pub struct Assignment {
    id: i32,
    pub user_id: i32,
    role_id: i32,
    is_default: bool,
    role: Role,
}

#[derive(Serialize)]
struct Role {
    id: i32,
    code: String,
    display_name: Option<String>,
}

/// Read all current assignments of a previously authorized target, not only
/// the role selected in their JWT. This endpoint historically has no ordering
/// contract and uses the explicit default flag for the frontend role menu.
pub async fn for_user(connection: &mut PgConnection, user: i32) -> Result<Vec<Assignment>, Error> {
    let rows = query(
        "SELECT a.id, a.user_id, a.role_id, a.is_default, r.code, r.display_name
           FROM public.assignments AS a
           JOIN public.roles AS r ON r.id = a.role_id
          WHERE a.user_id = $1 AND a.deleted_at IS NULL",
    )
    .bind(user)
    .fetch_all(connection)
    .await?;
    rows.into_iter().map(assignment).collect()
}

/// A page and its count are read from the caller's authorization snapshot.
pub async fn page(
    db: &mut PgConnection,
    skip: i64,
    limit: i64,
) -> Result<(i64, Vec<Assignment>), Error> {
    let rows = query(
        "SELECT a.id, a.user_id, a.role_id, a.is_default, r.code, r.display_name
        FROM public.assignments AS a JOIN public.roles AS r ON r.id=a.role_id
        WHERE a.deleted_at IS NULL ORDER BY a.id OFFSET $1 LIMIT $2",
    )
    .bind(skip)
    .bind(limit)
    .fetch_all(&mut *db)
    .await?;
    let total = query_scalar("SELECT count(*) FROM public.assignments WHERE deleted_at IS NULL")
        .fetch_one(db)
        .await?;
    Ok((
        total,
        rows.into_iter().map(assignment).collect::<Result<_, _>>()?,
    ))
}

fn assignment(row: PgRow) -> Result<Assignment, Error> {
    let role_id = row.try_get("role_id")?;
    Ok(Assignment {
        id: row.try_get("id")?,
        user_id: row.try_get("user_id")?,
        role_id,
        is_default: row.try_get("is_default")?,
        role: Role {
            id: role_id,
            code: row.try_get("code")?,
            display_name: row.try_get("display_name")?,
        },
    })
}
