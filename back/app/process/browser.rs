//! Bounded public fields only. Definition and run visibility is rechecked on every read.
use crate::app::process::persistence::browser as statements;
use super::run_access::{visible_run_projection};
use crate::core::{http::ApiError, user::Actor};
use serde_json::Value;
use sqlx::{Postgres, Transaction};

pub enum Target<'a> {
    Runs(Option<uuid::Uuid>),
    Definitions(Option<&'a str>, bool),
}

pub async fn resources(
    db: &mut Transaction<'_, Postgres>,
    actor: &Actor,
    agent: i32,
    management: bool,
    target: Target<'_>,
    query: &str,
    offset: usize,
    limit: usize,
) -> Result<Vec<Value>, ApiError> {
    let user = actor.user.id;
    let (global, admin) = if management {
        super::run_access::lock_management(db, user, actor.role_id).await?
    } else {
        (false, false)
    };
    let acting = (!management).then_some(agent);
    match target {
        Target::Runs(id) => {
            let mut sql=visible_run_projection(
                statements::RESOURCES_SELECT_NODE_RUNS,
                "",
                "($1::uuid IS NULL OR r.id=$1) AND (strpos(lower(concat_ws(' ',d.label,d.engine_process_id,r.status,r.id::text)),lower($6))>0)");
            sql.push_str(" ORDER BY r.created_at DESC,r.id OFFSET $7 LIMIT $8");
            Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(user)
                .bind(global)
                .bind(acting)
                .bind(admin)
                .bind(query)
                .bind(i64::try_from(offset).unwrap_or(i64::MAX))
                .bind(i64::try_from(limit).unwrap_or(i64::MAX))
                .fetch_all(&mut **db)
                .await?)
        }
        Target::Definitions(id, native) => {
    let engines = crate::app::process::capabilities::engines::catalogue(db, false).await?;
            let sql=statements::resources_select_definitions();
            Ok(sqlx::query_scalar(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(id)
                .bind(user)
                .bind(global)
                .bind(acting)
                .bind(admin)
                .bind(agent)
                .bind(native)
                .bind(query)
                .bind(i64::try_from(offset).unwrap_or(i64::MAX))
                .bind(i64::try_from(limit).unwrap_or(i64::MAX)).bind(engines)
                .fetch_all(&mut **db)
                .await?)
        }
    }
}
