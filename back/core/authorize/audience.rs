//! Live privilege checks for one bounded delivery batch. Ordinality matters
//! when two sessions of the same account have selected different roles.
use crate::core::user::Actor;
use sqlx::PgPool;

pub(crate) async fn check_many(
    pool: &PgPool,
    actors: &[&Actor],
    codes: &[&str],
) -> Result<Vec<bool>, sqlx::Error> {
    if actors.is_empty() || codes.contains(&"user") {
        return Ok(vec![true; actors.len()]);
    }
    if let [actor] = actors {
        return Ok(vec![super::check_any(pool, actor, codes).await?]);
    }
    let users: Vec<_> = actors.iter().map(|actor| actor.user.id).collect();
    let roles: Vec<_> = actors.iter().map(|actor| actor.role_id).collect();
    sqlx::query_scalar(concat!(
        "SELECT EXISTS(SELECT ",
        include_str!("grants.sql"),
        " AND a.user_id=target.user_id AND p.code=ANY($3)
           AND (target.role_id IS NULL OR a.role_id=target.role_id)
         )
         FROM unnest($1::int[], $2::int[]) WITH ORDINALITY AS target(user_id,role_id,position)
         ORDER BY target.position",
    ))
    .bind(users)
    .bind(roles)
    .bind(codes)
    .fetch_all(pool)
    .await
}
